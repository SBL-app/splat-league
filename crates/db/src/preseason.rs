//! Pré-saison en rondes suisses : création du conteneur, génération et régénération des rondes, classement.
//!
//! Modèle (#20) : un conteneur `divisions` (`kind = 'preseason'`, rang 0) porte des semaines et des matchs
//! `preseason` ; les byes sont dans `preseason_byes`. Toute écriture prend d'abord le verrou de la ligne de la
//! saison (seule) : les générations d'une même saison sont ainsi sérialisées.

use std::collections::{HashMap, HashSet};

use splat_core::roster::ROSTER_MIN;
use splat_core::standings::{PlayedMatch, compute_standings};
use splat_core::swiss::pairing::{SwissPairingInput, pair_swiss_round};
use splat_core::swiss::seeding::{PreseasonSeed, seed_preseason};
use splat_core::swiss::{SwissResult, SwissStandingRow, compute_swiss_standings};
use splat_core::time::build_season_weeks;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::admin::load_organization;
use crate::match_scores::{division_matches, scores};
use crate::{Db, Error, MatchKind, Result, SeasonStatus, SqlDate, ts};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CreatedPreseason {
    pub division_id: Uuid,
    pub weeks: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GeneratedRound {
    pub matches: usize,
    /// `season_teams.id` de l'équipe exemptée.
    pub bye: Option<Uuid>,
}

type Shuffle = Box<dyn FnOnce(Vec<Uuid>) -> Vec<Uuid> + Send>;

/// Options injectables : `shuffle` mélange les équipes sans historique à la ronde 1 (défaut : Fisher-Yates).
#[derive(Default)]
pub struct GenerateOpts {
    pub shuffle: Option<Shuffle>,
}

struct SeasonCfg {
    organization_id: Uuid,
    league_id: Uuid,
    status: SeasonStatus,
    first_monday: SqlDate,
    rounds: Option<i32>,
    preseason_first_monday: Option<String>,
}

/// Verrouille la ligne de la saison (seule, avant toute lecture jointe).
async fn lock_season(conn: &mut PgConnection, season_id: Uuid) -> Result<SeasonCfg> {
    let r = sqlx::query!(
        r#"select organization_id, league_id, status as "status: SeasonStatus", first_monday as "first_monday: SqlDate",
                  preseason_rounds, preseason_first_monday::text as "preseason_first_monday"
           from seasons where id = $1 for update"#,
        season_id
    )
    .fetch_optional(conn)
    .await?
    .ok_or(Error::SeasonNotFound)?;
    Ok(SeasonCfg {
        organization_id: r.organization_id,
        league_id: r.league_id,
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

/// Ce que les rondes déjà créées apprennent à l'appariement et au classement.
#[derive(Default)]
pub(crate) struct History {
    /// Résultats des rondes d'index < `before` (toutes si `None`).
    results: Vec<SwissResult<Uuid>>,
    /// Toutes les paires déjà créées, jouées ou non.
    met: Vec<(Uuid, Uuid)>,
    byes_used: Vec<Uuid>,
    /// Équipes apparaissant dans un match ou un bye.
    teams: HashSet<Uuid>,
}

pub(crate) async fn history(conn: &mut PgConnection, container: Uuid, before: Option<i32>) -> Result<History> {
    let index: HashMap<Uuid, i32> = sqlx::query!("select id, index from weeks where division_id = $1", container)
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|w| (w.id, w.index))
        .collect();
    let counted = |week: &Uuid| before.is_none_or(|b| index.get(week).is_some_and(|i| *i < b));
    let ms = division_matches(&mut *conn, container).await?;
    let score = scores(&mut *conn, &ms).await?;
    let byes = sqlx::query!(
        "select b.week_id, b.season_team_id from preseason_byes b join weeks w on w.id = b.week_id where w.division_id = $1",
        container
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut h = History { results: vec![], met: vec![], byes_used: vec![], teams: HashSet::new() };
    for m in &ms {
        h.met.push((m.team_a_id, m.team_b_id));
        h.teams.extend([m.team_a_id, m.team_b_id]);
        if !counted(&m.week_id) {
            continue;
        }
        h.results.push(match score.get(&m.id) {
            Some(sc) => SwissResult::Played { team_a: m.team_a_id, team_b: m.team_b_id, score_a: sc.a, score_b: sc.b },
            // Non validé (en retard, planifié, non joué…) : compte comme non joué, jamais comme une absence.
            None => SwissResult::NotPlayed { team_a: m.team_a_id, team_b: m.team_b_id },
        });
    }
    for b in byes {
        h.byes_used.push(b.season_team_id);
        h.teams.insert(b.season_team_id);
        if counted(&b.week_id) {
            h.results.push(SwissResult::Bye { team_id: b.season_team_id });
        }
    }
    Ok(h)
}

pub(crate) fn swiss(ids: &[Uuid], h: &History) -> Result<Vec<SwissStandingRow<Uuid>>> {
    let mut teams: Vec<Uuid> = ids.iter().copied().chain(h.teams.iter().copied()).collect::<HashSet<_>>().into_iter().collect();
    teams.sort();
    compute_swiss_standings(&teams, &h.results).map_err(|e| Error::InvalidSetting(e.to_string()))
}

/// Classement suisse courant de la pré-saison (toutes rondes).
pub async fn preseason_standings(db: &Db, season_id: Uuid) -> Result<Vec<SwissStandingRow<Uuid>>> {
    let mut conn = db.acquire().await?;
    let container = container_id(&mut conn, season_id).await?.ok_or(Error::PreseasonMissing)?;
    let ids: Vec<Uuid> = participants(&mut conn, season_id).await?.into_iter().map(|p| p.0).collect();
    let h = history(&mut conn, container, None).await?;
    swiss(&ids, &h)
}

/// Fisher-Yates ; aléa tiré d'UUID v4 (pas de dépendance supplémentaire).
fn fisher_yates(mut v: Vec<Uuid>) -> Vec<Uuid> {
    for i in (1..v.len()).rev() {
        let j = (Uuid::new_v4().as_u128() % (i as u128 + 1)) as usize;
        v.swap(i, j);
    }
    v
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

/// Ordre de la ronde 1 : division et rang final de la saison précédente de la ligue (la dernière terminée).
async fn seed_order(conn: &mut PgConnection, s: &SeasonCfg, parts: &[(Uuid, Uuid)], shuffle: Shuffle) -> Result<Vec<Uuid>> {
    let previous = previous_placements(conn, s.league_id, s.first_monday).await?;
    let seeds: Vec<_> = parts
        .iter()
        .map(|(st, team)| PreseasonSeed {
            team_id: *st,
            previous_division_rank: previous.get(team).map(|p| p.division_rank),
            previous_rank: previous.get(team).map(|p| p.rank),
        })
        .collect();
    seed_preseason(&seeds, shuffle).map_err(|e| Error::InvalidSetting(e.to_string()))
}

/// Une saison terminée n'accepte plus de génération ni de régénération.
fn ensure_open(s: &SeasonCfg) -> Result<()> {
    if s.status == SeasonStatus::Finished { Err(Error::SeasonNotEditable(s.status)) } else { Ok(()) }
}

/// Génère une ronde dans la transaction de l'appelant (qui a déjà pris le verrou de la saison).
async fn generate_in_tx(
    tx: &mut PgConnection,
    s: &SeasonCfg,
    season_id: Uuid,
    round: i32,
    opts: GenerateOpts,
) -> Result<GeneratedRound> {
    ensure_open(s)?;
    let rounds = s.rounds.ok_or(Error::PreseasonNotEnabled)?;
    let container = container_id(tx, season_id).await?.ok_or(Error::PreseasonMissing)?;
    if !(1..=rounds).contains(&round) {
        return Err(Error::InvalidSetting(format!("ronde {round} hors de 1..={rounds}")));
    }
    let week = sqlx::query_scalar!("select id from weeks where division_id = $1 and index = $2", container, round)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::PreseasonMissing)?;
    let busy = sqlx::query_scalar!(
        r#"select exists (select 1 from matches where week_id = $1) or exists (select 1 from preseason_byes where week_id = $1) as "busy!""#,
        week
    )
    .fetch_one(&mut *tx)
    .await?;
    if busy {
        return Err(Error::PreseasonRoundExists);
    }
    if round > 1 {
        let previous = sqlx::query_scalar!(
            r#"select exists (select 1 from matches m join weeks w on w.id = m.week_id where w.division_id = $1 and w.index = $2)
                   or exists (select 1 from preseason_byes b join weeks w on w.id = b.week_id where w.division_id = $1 and w.index = $2)
                   as "present!""#,
            container,
            round - 1
        )
        .fetch_one(&mut *tx)
        .await?;
        if !previous {
            return Err(Error::PreseasonPreviousRoundMissing);
        }
    }
    let parts = participants(tx, season_id).await?;
    if parts.len() < 2 {
        return Err(Error::NotEnoughTeams(parts.len()));
    }
    let h = history(tx, container, Some(round)).await?;
    let order = if round == 1 {
        let shuffle = opts.shuffle.unwrap_or_else(|| Box::new(fisher_yates));
        seed_order(tx, s, &parts, shuffle).await?
    } else {
        let ids: Vec<Uuid> = parts.iter().map(|p| p.0).collect();
        let rows = swiss(&ids, &h)?;
        let eligible: HashSet<Uuid> = ids.into_iter().collect();
        rows.into_iter().map(|r| r.team_id).filter(|t| eligible.contains(t)).collect()
    };
    let wins = swiss(&order, &h)?.into_iter().map(|r| (r.team_id, r.wins)).collect();
    let paired = pair_swiss_round(&SwissPairingInput { order, wins, met: h.met, byes_used: h.byes_used })
        .map_err(Error::PreseasonPairing)?;
    for p in &paired.pairings {
        sqlx::query!(
            "insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id, kind, status)
             values ($1, $2, $3, $3, $4, $5, 'preseason', 'unscheduled')",
            s.organization_id,
            container,
            week,
            p.home,
            p.away
        )
        .execute(&mut *tx)
        .await?;
    }
    if let Some(bye) = paired.bye {
        sqlx::query!(
            "insert into preseason_byes (organization_id, week_id, season_team_id) values ($1, $2, $3)",
            s.organization_id,
            week,
            bye
        )
        .execute(&mut *tx)
        .await?;
    }
    Ok(GeneratedRound { matches: paired.pairings.len(), bye: paired.bye })
}

/// Génère les matchs (et l'éventuel bye) de la ronde `round` (1-based).
pub async fn generate_preseason_round(db: &Db, season_id: Uuid, round: i32, opts: GenerateOpts) -> Result<GeneratedRound> {
    let mut tx = db.begin().await?;
    let s = lock_season(&mut tx, season_id).await?;
    let out = generate_in_tx(&mut tx, &s, season_id, round, opts).await?;
    tx.commit().await?;
    Ok(out)
}

/// Rondes de pré-saison dues (saison, ronde) : ronde ≥ 2 commencée (`starts_at` <= `now`), pas encore générée, ronde
/// précédente générée (sinon la génération échouerait à chaque tour), saison non terminée. Ordre : saison, ronde.
pub async fn due_preseason_rounds(db: &Db, now: jiff::Timestamp) -> Result<Vec<(Uuid, i32)>> {
    let rows = sqlx::query!(
        r#"select d.season_id, w.index from weeks w
           join divisions d on d.id = w.division_id join seasons s on s.id = d.season_id
           where w.kind = 'preseason' and d.kind = 'preseason' and s.status <> 'finished' and w.index >= 2 and w.starts_at <= $1
             and not exists (select 1 from matches where week_id = w.id)
             and not exists (select 1 from preseason_byes where week_id = w.id)
             and exists (select 1 from weeks p where p.division_id = w.division_id and p.index = w.index - 1
                         and (exists (select 1 from matches where week_id = p.id)
                              or exists (select 1 from preseason_byes where week_id = p.id)))
           order by d.season_id, w.index"#,
        ts(now) as crate::Ts
    )
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(|r| (r.season_id, r.index)).collect())
}

/// Supprime les matchs et le bye de la ronde puis la régénère. Refusée dès qu'un match de la ronde est planifié
/// ou a quitté l'état « non planifié ». Les rondes suivantes ne sont pas touchées : le staff doit les régénérer
/// lui-même (leur appariement dépend des résultats de celle-ci).
pub async fn regenerate_preseason_round(db: &Db, season_id: Uuid, round: i32, opts: GenerateOpts) -> Result<GeneratedRound> {
    let mut tx = db.begin().await?;
    let s = lock_season(&mut tx, season_id).await?;
    ensure_open(&s)?;
    let container = container_id(&mut tx, season_id).await?.ok_or(Error::PreseasonMissing)?;
    let week = sqlx::query_scalar!("select id from weeks where division_id = $1 and index = $2", container, round)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::PreseasonMissing)?;
    let locked = sqlx::query_scalar!(
        r#"select exists (select 1 from matches where week_id = $1 and (scheduled_at is not null or status <> 'unscheduled')) as "locked!""#,
        week
    )
    .fetch_one(&mut *tx)
    .await?;
    if locked {
        return Err(Error::PreseasonRoundNotEmpty);
    }
    sqlx::query!("delete from matches where week_id = $1", week).execute(&mut *tx).await?;
    sqlx::query!("delete from preseason_byes where week_id = $1", week).execute(&mut *tx).await?;
    let out = generate_in_tx(&mut tx, &s, season_id, round, opts).await?;
    tx.commit().await?;
    Ok(out)
}
