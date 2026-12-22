//! Pré-saison : conteneur, configuration, brouillons des matchs proposés et leur publication (SPEC §16).
//!
//! Modèle : un conteneur `divisions` (`kind = 'preseason'`, rang 0) porte des semaines et des matchs `preseason` ; les
//! repos sont dans `preseason_byes`. Une semaine est en brouillon tant que `weeks.published_at` est nul : ses matchs
//! proposés sont alors réservés au staff (`match_visible`, migration 0019). Toute écriture prend d'abord le verrou de
//! la ligne de la saison (seule) : les écritures d'une même saison sont ainsi sérialisées.
//!
//! Contrat : le rôle admin est contrôlé par l'appelant.
//!
//! Le classement suisse ([`preseason_standings`]) ne sert plus qu'aux écrans que #224 et #227 remplacent.

use std::collections::{BTreeSet, HashMap, HashSet};

use splat_core::preseason::pairing::{Intention, ProposalError, ProposalInput, WeekProposal, propose_week};
use splat_core::roster::ROSTER_MIN;
use splat_core::standings::{PlayedMatch, compute_standings};
use splat_core::swiss::{SwissResult, SwissStandingRow, compute_swiss_standings};
use splat_core::time::build_season_weeks;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::admin::load_organization;
use crate::bot_events::enqueue_bot_event;
use crate::match_scores::{division_matches, scores};
use crate::seeding::{Standing, current_standing, team_names};
use crate::week_config::week_config_on;
use crate::{Db, Error, MatchIntent, MatchKind, MatchOrigin, MatchStatus, Result, SeasonStatus, SqlDate, ts};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CreatedPreseason {
    pub division_id: Uuid,
    pub weeks: usize,
}

/// Brouillon généré.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WeekDraft {
    pub matches: usize,
    /// `season_teams.id` de l'équipe au repos.
    pub rest: Option<Uuid>,
    /// À montrer tel quel au staff : écart élargi, second repos anticipé, revanche d'un match libre, équipe écartée.
    pub warnings: Vec<String>,
}

pub(crate) struct SeasonCfg {
    pub organization_id: Uuid,
    pub status: SeasonStatus,
    first_monday: SqlDate,
    pub rounds: Option<i32>,
    preseason_first_monday: Option<String>,
}

/// Verrouille la ligne de la saison (seule, avant toute lecture jointe).
pub(crate) async fn lock_season(conn: &mut PgConnection, season_id: Uuid) -> Result<SeasonCfg> {
    let r = sqlx::query!(
        r#"select organization_id, status as "status: SeasonStatus", first_monday as "first_monday: SqlDate",
                  preseason_rounds, preseason_first_monday::text as "preseason_first_monday"
           from seasons where id = $1 for update"#,
        season_id
    )
    .fetch_optional(conn)
    .await?
    .ok_or(Error::SeasonNotFound)?;
    Ok(SeasonCfg {
        organization_id: r.organization_id,
        status: r.status,
        first_monday: r.first_monday,
        rounds: r.preseason_rounds,
        preseason_first_monday: r.preseason_first_monday,
    })
}

pub(crate) async fn container_id(conn: &mut PgConnection, season_id: Uuid) -> Result<Option<Uuid>> {
    Ok(sqlx::query_scalar!("select id from divisions where season_id = $1 and kind = 'preseason'", season_id)
        .fetch_optional(conn)
        .await?)
}

/// Crée le conteneur de pré-saison et ses semaines. Idempotent : un conteneur existant est renvoyé tel quel.
pub async fn create_preseason(db: &Db, season_id: Uuid) -> Result<CreatedPreseason> {
    let mut tx = db.begin().await?;
    let s = lock_season(&mut tx, season_id).await?;
    let (Some(rounds), Some(first)) = (s.rounds, s.preseason_first_monday.as_deref()) else {
        return Err(Error::PreseasonNotEnabled);
    };
    if let Some(division_id) = container_id(&mut tx, season_id).await? {
        let weeks = sqlx::query_scalar!(r#"select count(*) as "n!" from weeks where division_id = $1"#, division_id)
            .fetch_one(&mut *tx)
            .await?;
        return Ok(CreatedPreseason { division_id, weeks: weeks as usize });
    }
    if !matches!(s.status, SeasonStatus::Draft | SeasonStatus::Registration) {
        return Err(Error::SeasonNotEditable(s.status));
    }
    let org = load_organization(&mut tx, s.organization_id).await?;
    // Pas de rattrapage en pré-saison : la semaine de rattrapage éventuelle est ignorée.
    let bounds = build_season_weeks(first, rounds, 1, &org.timezone).map_err(|e| Error::InvalidSetting(e.to_string()))?;
    let division_id = sqlx::query_scalar!(
        "insert into divisions (organization_id, season_id, kind, rank, name) values ($1, $2, 'preseason', 0, 'Pré-saison')
         returning id",
        s.organization_id,
        season_id
    )
    .fetch_one(&mut *tx)
    .await?;
    let mut weeks = 0;
    for b in bounds.iter().filter(|b| !b.is_catchup) {
        sqlx::query!(
            "insert into weeks (organization_id, division_id, index, starts_at, ends_at, kind)
             values ($1, $2, $3, $4, $5, 'preseason')",
            s.organization_id,
            division_id,
            b.index,
            ts(b.starts_at) as _,
            ts(b.ends_at) as _
        )
        .execute(&mut *tx)
        .await?;
        weeks += 1;
    }
    tx.commit().await?;
    Ok(CreatedPreseason { division_id, weeks })
}

/// Équipes de la saison dont le roster compte au moins `ROSTER_MIN` joueurs actifs : (season_team, équipe durable).
async fn participants(conn: &mut PgConnection, season_id: Uuid) -> Result<Vec<(Uuid, Uuid)>> {
    let rows = sqlx::query!(
        "select st.id, st.team_id from season_teams st
         where st.season_id = $1
           and (select count(*) from roster_entries re where re.season_team_id = st.id and re.left_at is null) >= $2
         order by st.created_at, st.id",
        season_id,
        ROSTER_MIN
    )
    .fetch_all(conn)
    .await?;
    Ok(rows.into_iter().map(|r| (r.id, r.team_id)).collect())
}

/// Ce que les semaines publiées apprennent au classement suisse.
#[derive(Default)]
pub(crate) struct History {
    results: Vec<SwissResult<Uuid>>,
    /// Équipes apparaissant dans un match ou un repos.
    teams: HashSet<Uuid>,
}

pub(crate) async fn history(conn: &mut PgConnection, container: Uuid) -> Result<History> {
    let ms = division_matches(&mut *conn, container).await?;
    let score = scores(&mut *conn, &ms).await?;
    let byes = sqlx::query_scalar!(
        "select b.season_team_id from preseason_byes b join weeks w on w.id = b.week_id
         where w.division_id = $1 and w.published_at is not null",
        container
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut h = History::default();
    for m in &ms {
        h.teams.extend([m.team_a_id, m.team_b_id]);
        h.results.push(match score.get(&m.id) {
            Some(sc) => SwissResult::Played { team_a: m.team_a_id, team_b: m.team_b_id, score_a: sc.a, score_b: sc.b },
            // Non validé (en retard, planifié, non joué…) : compte comme non joué, jamais comme une absence.
            None => SwissResult::NotPlayed { team_a: m.team_a_id, team_b: m.team_b_id },
        });
    }
    for team_id in byes {
        h.teams.insert(team_id);
        h.results.push(SwissResult::Bye { team_id });
    }
    Ok(h)
}

pub(crate) fn swiss(ids: &[Uuid], h: &History) -> Result<Vec<SwissStandingRow<Uuid>>> {
    let mut teams: Vec<Uuid> = ids.iter().copied().chain(h.teams.iter().copied()).collect::<HashSet<_>>().into_iter().collect();
    teams.sort();
    compute_swiss_standings(&teams, &h.results).map_err(|e| Error::InvalidSetting(e.to_string()))
}

/// Classement suisse courant de la pré-saison (semaines publiées).
pub async fn preseason_standings(db: &Db, season_id: Uuid) -> Result<Vec<SwissStandingRow<Uuid>>> {
    let mut conn = db.acquire().await?;
    let container = container_id(&mut conn, season_id).await?.ok_or(Error::PreseasonMissing)?;
    let ids: Vec<Uuid> = participants(&mut conn, season_id).await?.into_iter().map(|p| p.0).collect();
    let h = history(&mut conn, container).await?;
    swiss(&ids, &h)
}

/// Division et classement final d'une équipe la saison précédente (#6 US 23).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviousPlacement {
    pub division_name: String,
    /// Rang de la division (1 = D1).
    pub division_rank: i32,
    /// Classement final dans la division (1 = premier).
    pub rank: i32,
}

/// Placement de chaque équipe durable (`teams.id`) dans la saison précédente de la ligue : la dernière terminée
/// avant `first_monday`. Vide s'il n'y en a pas.
pub(crate) async fn previous_placements(
    conn: &mut PgConnection,
    league_id: Uuid,
    first_monday: SqlDate,
) -> Result<HashMap<Uuid, PreviousPlacement>> {
    let prev = sqlx::query_scalar!(
        "select id from seasons where league_id = $1 and status = 'finished' and first_monday < $2
         order by first_monday desc limit 1",
        league_id,
        first_monday as _
    )
    .fetch_optional(&mut *conn)
    .await?;
    let mut previous = HashMap::new();
    let Some(prev) = prev else { return Ok(previous) };
    let divs = sqlx::query!("select id, rank, name from divisions where season_id = $1 and kind = 'division'", prev)
        .fetch_all(&mut *conn)
        .await?;
    for d in divs {
        let members =
            sqlx::query!("select id, team_id from season_teams where division_id = $1", d.id).fetch_all(&mut *conn).await?;
        let ms: Vec<_> = division_matches(&mut *conn, d.id)
            .await?
            .into_iter()
            .filter(|m| matches!(m.kind, MatchKind::Regular | MatchKind::Tiebreak) && m.is_concluded())
            .collect();
        let sc = scores(&mut *conn, &ms).await?;
        let played: Vec<_> = ms
            .iter()
            .map(|m| PlayedMatch {
                kind: m.kind.to_core(),
                team_a: m.team_a_id,
                team_b: m.team_b_id,
                score_a: sc[&m.id].a,
                score_b: sc[&m.id].b,
            })
            .collect();
        let ids: Vec<Uuid> = members.iter().map(|m| m.id).collect();
        let rows = compute_standings(&ids, &played).map_err(|e| Error::Import(e.to_string()))?;
        for r in rows {
            if let Some(m) = members.iter().find(|m| m.id == r.team_id) {
                previous.insert(
                    m.team_id,
                    PreviousPlacement { division_name: d.name.clone(), division_rank: d.rank, rank: r.rank as i32 },
                );
            }
        }
    }
    Ok(previous)
}

/// Une saison terminée n'accepte plus de changement.
fn ensure_open(s: &SeasonCfg) -> Result<()> {
    if s.status == SeasonStatus::Finished { Err(Error::SeasonNotEditable(s.status)) } else { Ok(()) }
}

/// Semaine de pré-saison à modifier, saison verrouillée.
pub(crate) struct DraftWeek {
    pub organization_id: Uuid,
    pub container: Uuid,
    pub id: Uuid,
    pub index: i32,
    pub drafted: bool,
    pub published: bool,
}

/// Verrouille la saison puis lit la semaine. Refuse une saison terminée et une semaine finie.
async fn lock_week(conn: &mut PgConnection, season_id: Uuid, index: i32, now: jiff::Timestamp) -> Result<DraftWeek> {
    let s = lock_season(conn, season_id).await?;
    ensure_open(&s)?;
    let container = container_id(conn, season_id).await?.ok_or(Error::PreseasonMissing)?;
    let w = sqlx::query!(
        r#"select id, ends_at as "ends_at: crate::Ts", (drafted_at is not null) as "drafted!",
                  (published_at is not null) as "published!"
           from weeks where division_id = $1 and index = $2"#,
        container,
        index
    )
    .fetch_optional(conn)
    .await?
    .ok_or(Error::PreseasonMissing)?;
    if w.ends_at.to_jiff() < now {
        return Err(Error::PreseasonWeekOver);
    }
    Ok(DraftWeek { organization_id: s.organization_id, container, id: w.id, index, drafted: w.drafted, published: w.published })
}

/// Rencontres qui comptent pour les revanches : (équipe A, équipe B, match libre ?). Les brouillons des semaines
/// passées, jamais publiés, ne comptent pas ; un match libre non joué non plus. Le brouillon de `week` est exclu.
async fn met(conn: &mut PgConnection, week: &DraftWeek, now: jiff::Timestamp) -> Result<Vec<(Uuid, Uuid, bool)>> {
    let rows = sqlx::query!(
        r#"select m.team_a_id, m.team_b_id, (m.preseason_origin is not distinct from 'free') as "free!"
           from matches m join weeks w on w.id = m.week_id
           where m.division_id = $1 and case when m.preseason_origin = 'free' then m.status <> 'not_played'
                 else m.week_id <> $2 and (w.published_at is not null or w.ends_at >= $3) end"#,
        week.container,
        week.id,
        ts(now) as crate::Ts
    )
    .fetch_all(conn)
    .await?;
    Ok(rows.into_iter().map(|r| (r.team_a_id, r.team_b_id, r.free)).collect())
}

/// Repos déjà pris, crédit des équipes arrivées en cours de pré-saison compris. `weeks` : par semaine déjà proposée,
/// (index, équipes en match, équipe au repos). Une équipe est arrivée à la première semaine où elle figure (`current`
/// si aucune) : elle est créditée du plus grand nombre de repos pris avant par une autre.
fn credited_rests(teams: &[Uuid], weeks: &[(i32, HashSet<Uuid>, Option<Uuid>)], current: i32) -> Vec<Uuid> {
    let mut rests: Vec<Uuid> = weeks.iter().filter_map(|w| w.2).collect();
    for &t in teams {
        let arrival = weeks.iter().filter(|w| w.1.contains(&t) || w.2 == Some(t)).map(|w| w.0).min().unwrap_or(current);
        let mut before: HashMap<Uuid, usize> = HashMap::new();
        for r in weeks.iter().filter(|w| w.0 < arrival).filter_map(|w| w.2) {
            *before.entry(r).or_default() += 1;
        }
        rests.extend(std::iter::repeat_n(t, before.into_values().max().unwrap_or(0)));
    }
    rests
}

async fn rests(conn: &mut PgConnection, week: &DraftWeek, teams: &[Uuid], now: jiff::Timestamp) -> Result<Vec<Uuid>> {
    let rows = sqlx::query!(
        r#"select w.index, b.season_team_id as "rest?",
                  array(select unnest(array[m.team_a_id, m.team_b_id]) from matches m
                        where m.week_id = w.id and m.preseason_origin is distinct from 'free') as "playing!"
           from weeks w left join preseason_byes b on b.week_id = w.id
           where w.division_id = $1 and w.id <> $2 and (w.published_at is not null or w.ends_at >= $3)"#,
        week.container,
        week.id,
        ts(now) as crate::Ts
    )
    .fetch_all(conn)
    .await?;
    let weeks: Vec<_> = rows.into_iter().map(|r| (r.index, r.playing.into_iter().collect(), r.rest)).collect();
    Ok(credited_rests(teams, &weeks, week.index))
}

/// Ce qui décide des avertissements d'un brouillon, matchs mis à part.
struct DraftContext {
    standing: Standing,
    names: HashMap<Uuid, String>,
    /// Équipes d'au moins `ROSTER_MIN` joueurs.
    ready: HashSet<Uuid>,
    /// Équipes prêtes et placées, la mieux classée d'abord.
    ranking: Vec<Uuid>,
    met: Vec<(Uuid, Uuid, bool)>,
    rests: Vec<Uuid>,
}

impl DraftContext {
    async fn load(conn: &mut PgConnection, season_id: Uuid, week: &DraftWeek, now: jiff::Timestamp) -> Result<Self> {
        let standing = current_standing(conn, season_id).await?;
        let names = team_names(conn, season_id).await?;
        let ready: HashSet<Uuid> = participants(conn, season_id).await?.into_iter().map(|p| p.0).collect();
        let ranking: Vec<Uuid> = standing.ratings.iter().map(|r| r.team_id).filter(|t| ready.contains(t)).collect();
        let met = met(conn, week, now).await?;
        let rests = rests(conn, week, &ranking, now).await?;
        Ok(DraftContext { standing, names, ready, ranking, met, rests })
    }

    /// Équipes sans match, écarts élargis, revanches d'un match libre, second repos anticipé.
    fn warnings(&self, matches: &[(Uuid, Uuid)], rest: Option<Uuid>) -> Result<Vec<String>> {
        let name = |id: &Uuid| self.names.get(id).map_or("?", String::as_str);
        let placed: HashSet<Uuid> = matches.iter().flat_map(|m| [m.0, m.1]).chain(rest).collect();
        let mut warnings = vec![];
        let mut list = |label: &str, teams: Vec<Uuid>| {
            if !teams.is_empty() {
                warnings.push(format!("{label} : {}", teams.iter().map(name).collect::<Vec<_>>().join(", ")));
            }
        };
        let (small, small_out): (Vec<Uuid>, Vec<Uuid>) =
            self.standing.ratings.iter().map(|r| r.team_id).filter(|t| !self.ready.contains(t)).partition(|t| placed.contains(t));
        let mut unplaced: Vec<Uuid> = self.ready.iter().copied().filter(|t| self.standing.zone(*t).is_err()).collect();
        unplaced.sort_by_key(|t| name(t).to_lowercase());
        list(&format!("sans match, moins de {ROSTER_MIN} joueurs"), small_out);
        list(&format!("dans le brouillon avec moins de {ROSTER_MIN} joueurs"), small);
        list("sans match, absente(s) du premier seeding", unplaced);
        list(
            "sans match, prête(s) depuis la génération : refaire le brouillon pour l'inclure",
            self.ranking.iter().copied().filter(|t| !placed.contains(t)).collect(),
        );
        // Comme à l'appariement : une zone sans aucune équipe prête ne compte pas dans l'écart.
        let zones: BTreeSet<usize> =
            self.ranking.iter().chain(&placed).map(|t| Ok(self.standing.zone(*t)?.1)).collect::<Result<_>>()?;
        for &(a, b) in matches {
            let teams = format!("{} – {}", name(&a), name(&b));
            let (za, zb) = (self.standing.zone(a)?.1, self.standing.zone(b)?.1);
            if zones.range(za.min(zb)..za.max(zb)).count() > 1 {
                warnings.push(format!("écart de division élargi : {teams}"));
            }
            if self.met.iter().any(|x| (x.0, x.1) == (a, b) || (x.1, x.0) == (a, b)) {
                warnings.push(format!("revanche d'un match libre : {teams}"));
            }
        }
        let rested = |t: &Uuid| self.rests.iter().filter(|r| *r == t).count();
        if let Some(rest) = rest.filter(|r| self.ranking.iter().any(|t| rested(t) < rested(r))) {
            warnings.push(format!("second repos anticipé : {}", name(&rest)));
        }
        Ok(warnings)
    }
}

/// Avertissements du brouillon enregistré, échanges compris. Brouillon vide ou classement incalculable (seeding absent,
/// score invalide) : la raison est le seul avertissement.
pub(crate) async fn draft_warnings(
    conn: &mut PgConnection,
    season_id: Uuid,
    week: &DraftWeek,
    matches: &[(Uuid, Uuid)],
    rest: Option<Uuid>,
    now: jiff::Timestamp,
) -> Result<Vec<String>> {
    let warnings = if matches.is_empty() {
        propose(conn, season_id, week, now).await.map(|_| vec![])
    } else {
        DraftContext::load(conn, season_id, week, now).await.and_then(|c| c.warnings(matches, rest))
    };
    match warnings {
        Err(e @ Error::Sqlx(_)) => Err(e),
        Err(e) => Ok(vec![e.to_string()]),
        ok => ok,
    }
}

/// Matchs proposés d'après le classement actuel, et ce que le staff doit savoir.
async fn propose(
    conn: &mut PgConnection,
    season_id: Uuid,
    week: &DraftWeek,
    now: jiff::Timestamp,
) -> Result<(WeekProposal<Uuid>, Vec<String>)> {
    let c = DraftContext::load(conn, season_id, week, now).await?;
    // Les zones se comptent sur le classement entier : une équipe écartée laisse sa zone plus petite.
    let mut division_sizes = c.standing.division_sizes.clone();
    for r in c.standing.ratings.iter().filter(|r| !c.ready.contains(&r.team_id)) {
        division_sizes[c.standing.zone(r.team_id)?.1] -= 1;
    }
    let pairs = |free: bool| c.met.iter().filter(|m| free || !m.2).map(|m| (m.0, m.1)).collect();
    let mut input = ProposalInput { ranking: c.ranking.clone(), division_sizes, met: pairs(true), rests: c.rests.clone() };
    let proposal = match propose_week(&input) {
        // Trop de rencontres libres : seules les revanches entre matchs proposés restent interdites.
        Err(ProposalError::NoValidPairing) => {
            input.met = pairs(false);
            propose_week(&input)?
        }
        r => r?,
    };
    let matches: Vec<(Uuid, Uuid)> = proposal.matches.iter().map(|m| (m.home, m.away)).collect();
    let warnings = c.warnings(&matches, proposal.rest)?;
    Ok((proposal, warnings))
}

/// (Re)génère le brouillon dans la transaction de l'appelant. Les matchs libres de la semaine ne sont pas touchés.
async fn draft_in_tx(conn: &mut PgConnection, season_id: Uuid, week: &DraftWeek, now: jiff::Timestamp) -> Result<WeekDraft> {
    let (proposal, warnings) = propose(conn, season_id, week, now).await?;
    sqlx::query!("delete from matches where week_id = $1 and preseason_origin is distinct from 'free'", week.id)
        .execute(&mut *conn)
        .await?;
    sqlx::query!("delete from preseason_byes where week_id = $1", week.id).execute(&mut *conn).await?;
    for m in &proposal.matches {
        insert_proposed(conn, week, m.home, m.away, intent(m.intention())).await?;
    }
    if let Some(rest) = proposal.rest {
        sqlx::query!(
            "insert into preseason_byes (organization_id, week_id, season_team_id) values ($1, $2, $3)",
            week.organization_id,
            week.id,
            rest
        )
        .execute(&mut *conn)
        .await?;
    }
    mark_drafted(conn, week.id, now).await?;
    Ok(WeekDraft { matches: proposal.matches.len(), rest: proposal.rest, warnings })
}

async fn insert_proposed(conn: &mut PgConnection, week: &DraftWeek, a: Uuid, b: Uuid, intent: MatchIntent) -> Result<()> {
    sqlx::query!(
        "insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id, kind, status,
                              preseason_origin, preseason_intent)
         values ($1, $2, $3, $3, $4, $5, 'preseason', 'unscheduled', $6, $7)",
        week.organization_id,
        week.container,
        week.id,
        a,
        b,
        MatchOrigin::Proposed as _,
        intent as _
    )
    .execute(conn)
    .await?;
    Ok(())
}

fn intent(i: Intention) -> MatchIntent {
    match i {
        Intention::ConfirmLevel => MatchIntent::ConfirmLevel,
        Intention::TestLimit => MatchIntent::TestLimit,
    }
}

async fn mark_drafted(conn: &mut PgConnection, week_id: Uuid, now: jiff::Timestamp) -> Result<()> {
    sqlx::query!("update weeks set drafted_at = $2 where id = $1", week_id, ts(now) as crate::Ts).execute(conn).await?;
    Ok(())
}

/// Événement `preseason.draft_ready` : le bot prévient le staff.
async fn notify_draft(conn: &mut PgConnection, season_id: Uuid, week: &DraftWeek, draft: &WeekDraft) -> Result<()> {
    let payload = serde_json::json!({
        "season_id": season_id, "week": week.index, "matches": draft.matches, "warnings": draft.warnings,
    });
    enqueue_bot_event(conn, week.organization_id, "preseason.draft_ready", &payload).await?;
    Ok(())
}

/// Génère ou refait, à la demande de l'admin, le brouillon de la semaine `index` (1-based). Refusé une fois la semaine
/// publiée. En cas d'erreur, le brouillon précédent est conservé. Les avertissements sont aussi envoyés au staff.
pub async fn generate_week_draft(db: &Db, season_id: Uuid, index: i32, now: jiff::Timestamp) -> Result<WeekDraft> {
    let mut tx = db.begin().await?;
    let week = lock_week(&mut tx, season_id, index, now).await?;
    if week.published {
        return Err(Error::PreseasonWeekPublished);
    }
    let draft = draft_in_tx(&mut tx, season_id, &week, now).await?;
    if !draft.warnings.is_empty() {
        notify_draft(&mut tx, season_id, &week, &draft).await?;
    }
    tx.commit().await?;
    Ok(draft)
}

/// Brouillon du lundi, pour la tâche du bot : le staff est toujours prévenu, une seule fois. `None` si la semaine a déjà
/// un brouillon ou est publiée (redémarrage, admin plus rapide). Sans seeding ou sans appariement possible, le
/// brouillon reste vide et le message en donne la raison : à l'admin de le générer ensuite.
///
/// Autre erreur de données (score validé invalide, Elo incalculable) : le staff est prévenu une fois par cause et la
/// semaine reste due, donc le brouillon vient seul une fois la cause corrigée. Une erreur de base de données est
/// renvoyée sans alerte : le tour suivant réessaie.
pub async fn generate_due_draft(db: &Db, season_id: Uuid, index: i32, now: jiff::Timestamp) -> Result<Option<WeekDraft>> {
    let mut tx = db.begin().await?;
    let week = lock_week(&mut tx, season_id, index, now).await?;
    if week.published || week.drafted {
        return Ok(None);
    }
    let draft = match draft_in_tx(&mut tx, season_id, &week, now).await {
        Err(e @ Error::Sqlx(_)) => return Err(e),
        // Toutes les autres erreurs sont levées avant la première écriture : la transaction reste utilisable.
        Err(e @ (Error::PreseasonSeedingMissing | Error::PreseasonProposal(_))) => {
            mark_drafted(&mut tx, week.id, now).await?;
            WeekDraft { matches: 0, rest: None, warnings: vec![e.to_string()] }
        }
        Err(e) => {
            let alert = notify_failure(&mut tx, season_id, &week, e).await?;
            tx.commit().await?;
            return Ok(alert);
        }
        Ok(draft) => draft,
    };
    notify_draft(&mut tx, season_id, &week, &draft).await?;
    tx.commit().await?;
    Ok(Some(draft))
}

/// Alerte du staff pour un brouillon à réessayer (`retry`). `None` si cette cause a déjà été signalée pour la semaine :
/// l'événement enfilé sert de mémoire, le verrou de la saison sérialise les appels.
async fn notify_failure(conn: &mut PgConnection, season_id: Uuid, week: &DraftWeek, e: Error) -> Result<Option<WeekDraft>> {
    let cause = match e {
        // Sans le préfixe « import : » ou « paramètre invalide : », trompeur ici.
        Error::Import(m) | Error::InvalidSetting(m) => m,
        e => e.to_string(),
    };
    let payload = serde_json::json!({
        "season_id": season_id, "week": week.index, "matches": 0, "warnings": [cause], "retry": true,
    });
    let known = sqlx::query_scalar!(
        r#"select exists (select 1 from bot_events where kind = 'preseason.draft_ready' and payload = $1) as "known!""#,
        payload
    )
    .fetch_one(&mut *conn)
    .await?;
    if known {
        return Ok(None);
    }
    enqueue_bot_event(conn, week.organization_id, "preseason.draft_ready", &payload).await?;
    Ok(Some(WeekDraft { matches: 0, rest: None, warnings: vec![cause] }))
}

/// Pré-saisons commencées dont le conteneur n'existe pas encore : à créer avec [`create_preseason`].
pub async fn preseasons_to_create(db: &Db, now: jiff::Timestamp) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar!(
        "select s.id from seasons s join organizations o on o.id = s.organization_id
         where s.status = 'registration' and s.preseason_first_monday::timestamp at time zone o.timezone <= $1
           and s.first_monday::timestamp at time zone o.timezone > $1
           and not exists (select 1 from divisions d where d.season_id = s.id and d.kind = 'preseason')
         order by s.id",
        ts(now) as crate::Ts
    )
    .fetch_all(db)
    .await?)
}

/// Semaines en cours sans brouillon : (saison, index). Une semaine finie n'est jamais rattrapée.
pub async fn due_week_drafts(db: &Db, now: jiff::Timestamp) -> Result<Vec<(Uuid, i32)>> {
    let rows = sqlx::query!(
        "select d.season_id, w.index from weeks w join divisions d on d.id = w.division_id join seasons s on s.id = d.season_id
         where d.kind = 'preseason' and s.status in ('registration', 'running') and w.drafted_at is null
           and w.published_at is null and w.starts_at <= $1 and w.ends_at >= $1
         order by d.season_id, w.index",
        ts(now) as crate::Ts
    )
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(|r| (r.season_id, r.index)).collect())
}

/// Échange deux équipes d'une semaine : chacune prend la place de l'autre (match ou repos). L'intention des matchs
/// touchés est recalculée. Refusé si une équipe n'a pas de place dans la semaine, si elles se rencontrent déjà, ou si
/// l'échange crée une revanche (match proposé ou libre).
///
/// Semaine publiée : refusé si un des matchs touchés est planifié ou joué. Chaque match touché est supprimé et recréé :
/// ses créneaux disparaissent, et ni l'ancien fil Discord ni ses boutons ne mènent au nouveau match. Un match qui avait
/// un fil ou une annonce enfile `match.replaced` `{week_id, thread_id, announcement_ids, team_a_id, team_b_id}` (retrait
/// des joueurs, annonce corrigée) ; `week-start` ouvre les nouveaux fils.
pub async fn swap_teams(db: &Db, season_id: Uuid, index: i32, x: Uuid, y: Uuid, now: jiff::Timestamp) -> Result<()> {
    let mut tx = db.begin().await?;
    let week = lock_week(&mut tx, season_id, index, now).await?;
    // Verrou : un créneau accepté au même moment passe avant (match planifié, échange refusé) ou trouve le match disparu.
    let matches = sqlx::query!(
        r#"select id, team_a_id, team_b_id, status as "status: MatchStatus", discord_thread_id,
                  (select a.message_id from week_announcements a where a.week_id = $1 and a.match_id = matches.id) as announcement_id
           from matches where week_id = $1 and preseason_origin = 'proposed' order by id for update"#,
        week.id
    )
    .fetch_all(&mut *tx)
    .await?;
    let rest = sqlx::query_scalar!("select season_team_id from preseason_byes where week_id = $1", week.id)
        .fetch_optional(&mut *tx)
        .await?;
    let place = |t: Uuid| {
        let m = matches.iter().find(|m| m.team_a_id == t || m.team_b_id == t).map(|m| Some(m.id));
        m.or((rest == Some(t)).then_some(None))
            .ok_or(Error::PreseasonSwap("une des équipes n'a ni match proposé ni repos cette semaine"))
    };
    if place(x)? == place(y)? {
        return Err(Error::PreseasonSwap("ces deux équipes sont déjà dans le même match"));
    }
    let swapped = |t: Uuid| {
        if t == x {
            y
        } else if t == y {
            x
        } else {
            t
        }
    };
    // L'équipe au repos change : le message qui la cite est à corriger aussi.
    let rest_message = if rest.is_some_and(|r| r == x || r == y) {
        sqlx::query_scalar!("select message_id from week_announcements where week_id = $1 and match_id is null", week.id)
            .fetch_optional(&mut *tx)
            .await?
            .flatten()
    } else {
        None
    };
    let met = met(&mut tx, &week, now).await?;
    let standing = current_standing(&mut tx, season_id).await?;
    for m in &matches {
        let (a, b) = (swapped(m.team_a_id), swapped(m.team_b_id));
        if (a, b) == (m.team_a_id, m.team_b_id) {
            continue;
        }
        if week.published && m.status != MatchStatus::Unscheduled {
            return Err(Error::PreseasonSwap("un des matchs concernés est déjà planifié ou joué"));
        }
        if met.iter().any(|p| (p.0, p.1) == (a, b) || (p.1, p.0) == (a, b)) {
            return Err(Error::PreseasonSwap("ces équipes se sont déjà rencontrées, ou vont le faire"));
        }
        // Comme à la génération : la mieux classée est l'équipe A.
        let ((rank_a, zone_a), (rank_b, zone_b)) = (standing.zone(a)?, standing.zone(b)?);
        let (a, b) = if rank_a < rank_b { (a, b) } else { (b, a) };
        let intent = if zone_a == zone_b { MatchIntent::ConfirmLevel } else { MatchIntent::TestLimit };
        if week.published {
            sqlx::query!("delete from matches where id = $1", m.id).execute(&mut *tx).await?;
            insert_proposed(&mut tx, &week, a, b, intent).await?;
            let announcements: Vec<&String> = m.announcement_id.iter().chain(&rest_message).collect();
            if m.discord_thread_id.is_some() || !announcements.is_empty() {
                let payload = serde_json::json!({
                    "week_id": week.id, "thread_id": m.discord_thread_id, "announcement_ids": announcements,
                    "team_a_id": m.team_a_id, "team_b_id": m.team_b_id,
                });
                enqueue_bot_event(&mut tx, week.organization_id, "match.replaced", &payload).await?;
            }
            continue;
        }
        sqlx::query!(
            "update matches set team_a_id = $2, team_b_id = $3, preseason_intent = $4 where id = $1",
            m.id,
            a,
            b,
            intent as _
        )
        .execute(&mut *tx)
        .await?;
    }
    if let Some(r) = rest {
        sqlx::query!("update preseason_byes set season_team_id = $2 where week_id = $1", week.id, swapped(r))
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Publie le brouillon : ses matchs deviennent visibles des joueurs, `week-start` ouvre leurs fils et les annonce.
/// Refusé sans cartes imposées. La première publication fige le premier seeding.
/// `false` si la semaine était déjà publiée (double envoi) : rien ne change.
pub async fn publish_week(db: &Db, season_id: Uuid, index: i32, now: jiff::Timestamp) -> Result<bool> {
    let mut tx = db.begin().await?;
    let week = lock_week(&mut tx, season_id, index, now).await?;
    if week.published {
        return Ok(false);
    }
    let ready = sqlx::query_scalar!(
        r#"select exists (select 1 from matches where week_id = $1 and preseason_origin = 'proposed') as "ready!""#,
        week.id
    )
    .fetch_one(&mut *tx)
    .await?;
    if !ready {
        return Err(Error::PreseasonDraftEmpty);
    }
    if week_config_on(&mut tx, week.id).await?.is_none() {
        return Err(Error::PreseasonMapsMissing);
    }
    sqlx::query!("update weeks set published_at = $2 where id = $1", week.id, ts(now) as crate::Ts).execute(&mut *tx).await?;
    sqlx::query!(
        "update seasons set preseason_seeding_frozen_at = $2 where id = $1 and preseason_seeding_frozen_at is null",
        season_id,
        ts(now) as crate::Ts
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

/// Configuration de la pré-saison d'une saison (#25, US 1, 2, 13).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreseasonConfig {
    pub rounds: i32,
    /// `AAAA-MM-JJ` : un lundi antérieur au premier lundi de la saison régulière.
    pub first_monday: String,
    pub required: bool,
    /// `None` : ⌈rondes / 2⌉ si la pré-saison est obligatoire.
    pub min_matches: Option<i32>,
}

/// Une semaine du conteneur, vue du back-office.
#[derive(Debug, Clone)]
pub struct PreseasonRound {
    pub index: i32,
    pub starts_at: crate::Ts,
    /// Brouillon généré (même vide) ou semaine publiée.
    pub drafted: bool,
    pub published: bool,
}

#[derive(Debug, Clone)]
pub struct PreseasonAdmin {
    pub config: Option<PreseasonConfig>,
    /// Équipes inscrites : base du nombre de rondes suggéré.
    pub team_count: usize,
    /// Vide tant que le conteneur n'est pas créé.
    pub rounds: Vec<PreseasonRound>,
}

/// Lecture du back-office de la saison. Lecture seule.
pub async fn preseason_admin(db: &Db, season_id: Uuid) -> Result<PreseasonAdmin> {
    let mut conn = db.acquire().await?;
    let s = sqlx::query!(
        r#"select preseason_rounds, preseason_first_monday::text as "first_monday", preseason_required, preseason_min_matches,
                  (select count(*) from season_teams st where st.season_id = s.id) as "teams!"
           from seasons s where id = $1"#,
        season_id
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(Error::SeasonNotFound)?;
    let rounds = sqlx::query!(
        r#"select w.index, w.starts_at as "starts_at: crate::Ts",
                  (w.drafted_at is not null or w.published_at is not null) as "drafted!",
                  (w.published_at is not null) as "published!"
           from weeks w join divisions d on d.id = w.division_id
           where d.season_id = $1 and d.kind = 'preseason' order by w.index"#,
        season_id
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(PreseasonAdmin {
        config: s.preseason_rounds.zip(s.first_monday).map(|(rounds, first_monday)| PreseasonConfig {
            rounds,
            first_monday,
            required: s.preseason_required,
            min_matches: s.preseason_min_matches,
        }),
        team_count: s.teams as usize,
        rounds: rounds
            .into_iter()
            .map(|r| PreseasonRound { index: r.index, starts_at: r.starts_at, drafted: r.drafted, published: r.published })
            .collect(),
    })
}

/// Durée proposée par défaut, en semaines (SPEC §16).
pub const PRESEASON_DEFAULT_WEEKS: i32 = 4;
/// Plafond de la durée, en semaines.
pub const PRESEASON_MAX_ROUNDS: i32 = 16;

/// Écrit la configuration (`None` : pas de pré-saison, le premier seeding est alors effacé). Saison en brouillon ou en
/// inscription. Dès qu'un match existe, proposé ou libre, la pré-saison ne se désactive plus et son premier lundi est
/// figé ; la durée reste modifiable (voir [`resize`]). `drop_drafts` : l'admin accepte de perdre le brouillon des semaines
/// retirées ; sans cela, `Error::PreseasonDraftRemoval` et rien ne change.
pub async fn set_preseason_config(
    db: &Db,
    season_id: Uuid,
    config: Option<&PreseasonConfig>,
    drop_drafts: bool,
    now: jiff::Timestamp,
) -> Result<()> {
    let mut tx = db.begin().await?;
    let s = lock_season(&mut tx, season_id).await?;
    if !matches!(s.status, SeasonStatus::Draft | SeasonStatus::Registration) {
        return Err(Error::SeasonNotEditable(s.status));
    }
    let invalid = |m: &str| Err(Error::InvalidSetting(m.into()));
    if let Some(c) = config {
        if !(1..=PRESEASON_MAX_ROUNDS).contains(&c.rounds) {
            return Err(Error::InvalidSetting(format!(
                "durée de la pré-saison comprise entre 1 et {PRESEASON_MAX_ROUNDS} semaines"
            )));
        }
        let regular = s.first_monday.to_jiff();
        match c.first_monday.parse::<jiff::civil::Date>() {
            Err(_) => return invalid("premier lundi de la pré-saison : date attendue (AAAA-MM-JJ)"),
            Ok(d) if d.weekday() != jiff::civil::Weekday::Monday => return invalid("la pré-saison commence un lundi"),
            Ok(d) if d >= regular => return invalid("la pré-saison commence avant la saison régulière"),
            // Écart en jours entre deux lundis : multiple de 7, sans débordement.
            Ok(d) if i64::from(c.rounds) * 7 > i64::from((regular - d).get_days()) => {
                return invalid("la pré-saison doit se terminer au plus tard au début de la saison régulière");
            }
            Ok(_) => {}
        }
        if c.min_matches.is_some_and(|m| !(0..=c.rounds).contains(&m)) {
            return invalid("le minimum de matchs est compris entre 0 et le nombre de semaines");
        }
    }
    let unchanged =
        (s.rounds, s.preseason_first_monday.as_deref()) == (config.map(|c| c.rounds), config.map(|c| &*c.first_monday));
    if let Some(container) = container_id(&mut tx, season_id).await?.filter(|_| !unchanged) {
        let used = sqlx::query_scalar!(
            r#"select exists (select 1 from matches m join weeks w on w.id = m.week_id where w.division_id = $1)
                   or exists (select 1 from preseason_byes b join weeks w on w.id = b.week_id where w.division_id = $1)
                   as "used!""#,
            container
        )
        .fetch_one(&mut *tx)
        .await?;
        match config {
            None if used => {
                return invalid("une semaine ou un match libre existe déjà : la pré-saison ne peut plus être désactivée");
            }
            None => _ = sqlx::query!("delete from divisions where id = $1", container).execute(&mut *tx).await?,
            Some(c) if used && s.preseason_first_monday.as_ref() != Some(&c.first_monday) => {
                return invalid("une semaine ou un match libre existe déjà : le premier lundi ne change plus");
            }
            Some(c) => resize(&mut tx, (s.organization_id, container), c, used, drop_drafts, now).await?,
        }
    }
    sqlx::query!(
        "update seasons set preseason_rounds = $2, preseason_first_monday = $3::text::date, preseason_required = $4,
                preseason_min_matches = $5 where id = $1",
        season_id,
        config.map(|c| c.rounds),
        config.map(|c| c.first_monday.clone()),
        config.is_some_and(|c| c.required),
        config.and_then(|c| c.min_matches)
    )
    .execute(&mut *tx)
    .await?;
    if config.is_none() {
        sqlx::query!(
            "update seasons set preseason_division_sizes = null, preseason_seeding_frozen_at = null where id = $1",
            season_id
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!("update season_teams set preseason_seed = null where season_id = $1", season_id).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Aligne les semaines du conteneur sur la configuration ; les cartes déjà définies sont gardées. `used` : un match ou un
/// repos existe, le premier lundi n'a alors pas changé.
///
/// Une semaine retirée perd son brouillon, si `drop_drafts` ; refusé si elle est publiée, commencée ou porte un match libre. L'échéance
/// des matchs libres suit la nouvelle fin : refusé si l'un d'eux est planifié après, ses créneaux ouverts plus tardifs
/// sont retirés, et `preseason.deadline_changed` `{match_id}` prévient le fil de chaque match à jouer.
async fn resize(
    conn: &mut PgConnection,
    (organization_id, container): (Uuid, Uuid),
    c: &PreseasonConfig,
    used: bool,
    drop_drafts: bool,
    now: jiff::Timestamp,
) -> Result<()> {
    let org = load_organization(conn, organization_id).await?;
    let bounds =
        build_season_weeks(&c.first_monday, c.rounds, 0, &org.timezone).map_err(|e| Error::InvalidSetting(e.to_string()))?;
    let end = bounds.last().expect("au moins une semaine").ends_at;
    if used {
        let removed = sqlx::query!(
            r#"select w.index, (w.published_at is not null) as "published!", w.starts_at <= $3 as "started!",
                      exists (select 1 from matches m where m.week_id = w.id and m.preseason_origin = 'free') as "free!",
                      exists (select 1 from matches m where m.week_id = w.id) as "drafted!"
               from weeks w where w.division_id = $1 and w.index > $2 order by w.index"#,
            container,
            c.rounds,
            ts(now) as crate::Ts
        )
        .fetch_all(&mut *conn)
        .await?;
        let mut drafts = vec![];
        for w in removed {
            let reason = match (w.published, w.free, w.started) {
                (true, ..) => "est publiée",
                (_, true, _) => "porte un match libre",
                (.., true) => "a déjà commencé",
                _ => {
                    drafts.extend(w.drafted.then(|| w.index.to_string()));
                    continue;
                }
            };
            return Err(Error::InvalidSetting(format!("la semaine {} {reason} : elle ne peut plus être retirée", w.index)));
        }
        if !drafts.is_empty() && !drop_drafts {
            return Err(Error::PreseasonDraftRemoval(drafts.join(", ")));
        }
        // Verrou des matchs avant leurs créneaux, comme `slots`.
        let open = sqlx::query!(
            r#"select id, discord_thread_id, coalesce(scheduled_at > $2, false) as "late!" from matches
               where division_id = $1 and preseason_origin = 'free' and status in ('unscheduled', 'scheduled', 'in_progress')
               order by id for update"#,
            container,
            ts(end) as crate::Ts
        )
        .fetch_all(&mut *conn)
        .await?;
        if open.iter().any(|m| m.late) {
            return Err(Error::InvalidSetting("un match libre est planifié après la nouvelle fin de la pré-saison".into()));
        }
        let ids: Vec<Uuid> = open.iter().map(|m| m.id).collect();
        sqlx::query!(
            "update slot_proposals set status = 'withdrawn' where match_id = any($1) and status = 'open' and starts_at > $2",
            &ids,
            ts(end) as crate::Ts
        )
        .execute(&mut *conn)
        .await?;
        // Prolongation : la relance du jeudi, faite la dernière semaine, est à refaire.
        sqlx::query!(
            "update matches set nudge_sent_at = null where id = any($1) and nudge_sent_at is not null
             and $2 > (select max(ends_at) from weeks where division_id = $3)",
            &ids,
            ts(end) as crate::Ts,
            container
        )
        .execute(&mut *conn)
        .await?;
        for m in open.iter().filter(|m| m.discord_thread_id.is_some()) {
            let payload = serde_json::json!({ "match_id": m.id });
            enqueue_bot_event(conn, organization_id, "preseason.deadline_changed", &payload).await?;
        }
        sqlx::query!(
            "delete from matches m using weeks w where w.id = m.week_id and w.division_id = $1 and w.index > $2",
            container,
            c.rounds
        )
        .execute(&mut *conn)
        .await?;
    }
    sqlx::query!("delete from weeks where division_id = $1 and index > $2", container, c.rounds).execute(&mut *conn).await?;
    for b in bounds {
        // Semaine déplacée : son brouillon, vide, reste à générer.
        sqlx::query!(
            "insert into weeks (organization_id, division_id, index, starts_at, ends_at, kind)
             values ($1, $2, $3, $4, $5, 'preseason')
             on conflict (division_id, index) do update set starts_at = excluded.starts_at, ends_at = excluded.ends_at, drafted_at = null
             where weeks.starts_at <> excluded.starts_at",
            organization_id,
            container,
            b.index,
            ts(b.starts_at) as _,
            ts(b.ends_at) as _
        )
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repos_credites_a_l_arrivee() {
        let id = Uuid::from_u128;
        let week = |i, playing: &[u128], rest| (i, playing.iter().map(|n| id(*n)).collect(), Some(id(rest)));
        // 1, 2, 3 dès la semaine 1 ; 4 et 5 arrivent en semaine 2 ; 9 n'a encore jamais figuré.
        let weeks = [week(1, &[1, 2], 3), week(2, &[1, 3, 4, 5], 2), week(3, &[1, 2, 3, 5], 4)];
        let teams: Vec<Uuid> = [1, 2, 3, 4, 5, 9].map(id).to_vec();
        let rests = credited_rests(&teams, &weeks, 4);
        let count = |n: u128| rests.iter().filter(|r| **r == id(n)).count();
        assert_eq!([1, 2, 3, 4, 5, 9].map(count), [0, 1, 1, 2, 1, 1]);
    }
}
