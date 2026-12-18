//! Import dans la nouvelle base (#51) : organisation, ligue, utilisateurs, saisons, divisions, équipes, inscriptions,
//! semaines et matchs, en **une** transaction. Préconditions vérifiées avant toute écriture, contrôles de comptage
//! avant `COMMIT`. Les messages d'erreur ne citent ni nom ni identifiant de ligne.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use anyhow::{Context, anyhow, bail};
use jiff::ToSpan;
use jiff::civil::{Date, DateTime};
use serde::Serialize;
use serde_json::Value;
use splat_core::time::build_season_weeks;
use splat_db::{SqlDate, Ts, ts};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::check::{Normalized, analyze, rank};
use crate::decisions::{Decision, Decisions, Problem, validate};
use crate::history::{self, History};
use crate::legacy::{Game, LegacySnapshot};

/// Fuseau de l'organisation créée, et des horodatages sans fuseau de l'ancienne base.
pub const TIMEZONE: &str = "Europe/Paris";

pub struct Params {
    pub guild_id: String,
    pub organization_name: String,
    pub league_name: String,
}

/// Une égalité de comptage : ancien côté (`attendu`) contre nouvelles lignes + lignes comptées à part (`obtenu`).
#[derive(Debug, Serialize)]
pub struct Check {
    pub controle: &'static str,
    pub attendu: i64,
    pub obtenu: i64,
}

/// Comptes uniquement : c'est le contenu de `comptages.json` et de la sortie standard.
#[derive(Debug, Serialize)]
pub struct Counts {
    pub lignes: BTreeMap<&'static str, i64>,
    pub controles: Vec<Check>,
    pub ok: bool,
}

#[derive(Debug)]
pub enum Failure {
    /// Code de sortie 2 ; rien n'est écrit. `problems` : seulement pour `DECISIONS_INCOMPLETE`.
    Precondition { code: &'static str, problems: Vec<Problem> },
    /// Code de sortie 1 : un contrôle de comptage a échoué, `ROLLBACK`.
    Counts(Counts),
    /// Code de sortie 1, `ROLLBACK`.
    Error(anyhow::Error),
}

impl From<anyhow::Error> for Failure {
    fn from(e: anyhow::Error) -> Self {
        Failure::Error(e)
    }
}

impl From<sqlx::Error> for Failure {
    fn from(e: sqlx::Error) -> Self {
        Failure::Error(e.into())
    }
}

/// (entité, ancien id, nouvel uuid) : une ligne de `correspondance.csv`.
pub type Mapping = Vec<(&'static str, i64, Uuid)>;

/// Ce que `write` laisse à l'écriture de l'historique (#52).
pub struct Written {
    pub org: Uuid,
    pub mapping: Mapping,
    pub seasons: HashMap<i64, Uuid>,
    /// (saison, équipe canonique) → inscription.
    pub season_teams: HashMap<(i64, i64), Uuid>,
}

pub struct Imported {
    pub counts: Counts,
    pub mapping: Mapping,
}

fn precondition(code: &'static str) -> Failure {
    Failure::Precondition { code, problems: vec![] }
}

pub(crate) fn field<'a>(d: &'a Decisions, key: &str, name: &str) -> Option<&'a Value> {
    d.decisions.get(key)?.fields.get(name)
}

/// Lundi ≤ `date` (#45 §3b).
fn monday_on_or_before(date: Date) -> Date {
    date - i64::from(date.weekday().to_monday_zero_offset()).days()
}

/// Horodatage sans fuseau de l'ancienne base, lu comme une heure locale de l'organisation.
pub(crate) fn local(dt: Option<DateTime>) -> anyhow::Result<Option<Ts>> {
    dt.map(|d| Ok(ts(d.in_tz(TIMEZONE)?.timestamp()))).transpose()
}

/// Statut et score d'un match importé (tableau de #51).
enum Outcome {
    Validated(i32, i32),
    Forfeit(&'static str),
    Unplayed,
}

fn outcome(g: &Game, d: Option<&Decision>) -> anyhow::Result<Outcome> {
    let int = |v: Option<i64>| v.and_then(|x| i32::try_from(x).ok()).ok_or_else(|| anyhow!("score de match inexploitable"));
    let Some(d) = d else {
        // Conforme : une décision n'existe que pour un constat (sinon `unknown_key`), et tout constat en a une.
        return Ok(match (g.is_forfeit, g.forfeit_team) {
            (true, Some(1)) => Outcome::Forfeit("A"),
            (true, Some(2)) => Outcome::Forfeit("B"),
            (true, _) => bail!("forfait sans équipe forfaitaire ni décision"),
            (false, _) => Outcome::Validated(int(g.score1)?, int(g.score2)?),
        });
    };
    Ok(match d.action.as_deref() {
        Some("historical") => {
            let s = d.fields.get("score").and_then(Value::as_array).ok_or_else(|| anyhow!("décision de score invalide"))?;
            Outcome::Validated(int(s.first().and_then(Value::as_i64))?, int(s.get(1).and_then(Value::as_i64))?)
        }
        Some("forfeit") => {
            Outcome::Forfeit(if d.fields.get("loser").and_then(Value::as_str) == Some("team1") { "A" } else { "B" })
        }
        Some("unplayed") => Outcome::Unplayed,
        _ => bail!("décision de match inattendue"),
    })
}

pub async fn import(target: &PgPool, s: &LegacySnapshot, d: &Decisions, p: &Params) -> Result<Imported, Failure> {
    // Toute sortie anticipée (`?`, contrôle en échec) abandonne `tx` : sqlx fait alors un ROLLBACK.
    let mut tx = target.begin().await?;

    // 1. Migrations à jour (table absente : aucune migration).
    let has_table: bool = sqlx::query_scalar("select to_regclass('_sqlx_migrations') is not null").fetch_one(&mut *tx).await?;
    let applied: i64 = if has_table {
        sqlx::query_scalar("select count(*) from _sqlx_migrations where success").fetch_one(&mut *tx).await?
    } else {
        0
    };
    if applied != splat_db::MIGRATOR.iter().count() as i64 {
        return Err(precondition("MIGRATIONS_NOT_APPLIED"));
    }

    // 2. Base cible vide (une organisation déjà créée pour ce serveur est réutilisée).
    let c = sqlx::query!(
        r#"select (select count(*) from users) + (select count(*) from teams) + (select count(*) from seasons)
                  + (select count(*) from leagues) + (select count(*) from matches) as "rows!",
                  (select count(*) from organizations) as "orgs!",
                  (select id from organizations where discord_guild_id = $1) as existing"#,
        p.guild_id
    )
    .fetch_one(&mut *tx)
    .await?;
    if c.rows > 0 || c.orgs > 1 || (c.orgs == 1 && c.existing.is_none()) {
        return Err(precondition("TARGET_NOT_EMPTY"));
    }

    // 3. Décisions complètes : validation de #50, sur les constats calculés après les fusions décidées.
    let analysis = analyze(s, Some(d));
    let problems = validate(&analysis.findings, s, d);
    if !problems.is_empty() {
        return Err(Failure::Precondition { code: "DECISIONS_INCOMPLETE", problems });
    }

    let written = write(&mut tx, s, d, p, c.existing, &analysis.normalized).await?;
    // #52 : rosters, reports, litiges et propositions de créneau, dans la même transaction, avant les contrôles.
    let history = history::write(&mut tx, s, d, &analysis.normalized, &written).await?;
    let mapping = written.mapping;
    let counts = counts(&mut tx, s, d, &analysis.normalized, &mapping, &history).await?;
    if !counts.ok {
        return Err(Failure::Counts(counts));
    }
    tx.commit().await?;
    Ok(Imported { counts, mapping })
}

/// Équipes canoniques exclues par décision (`team:<id>` → `exclude`).
pub(crate) fn excluded_teams(d: &Decisions, n: &Normalized) -> BTreeSet<i64> {
    d.decisions
        .iter()
        .filter(|(_, x)| x.action.as_deref() == Some("exclude"))
        .filter_map(|(k, _)| k.strip_prefix("team:")?.parse::<i64>().ok())
        .filter_map(|id| n.team_of.get(&id).copied())
        .collect()
}

async fn write(
    tx: &mut PgConnection,
    s: &LegacySnapshot,
    d: &Decisions,
    p: &Params,
    existing_org: Option<Uuid>,
    n: &Normalized,
) -> anyhow::Result<Written> {
    let mut mapping = vec![];

    let org = match existing_org {
        Some(id) => id,
        None => {
            let id = Uuid::new_v4();
            sqlx::query!(
                "insert into organizations (id, discord_guild_id, name, timezone) values ($1, $2, $3, $4)",
                id,
                p.guild_id,
                p.organization_name,
                TIMEZONE
            )
            .execute(&mut *tx)
            .await?;
            id
        }
    };
    let league = Uuid::new_v4();
    sqlx::query!("insert into leagues (id, organization_id, name) values ($1, $2, $3)", league, org, p.league_name)
        .execute(&mut *tx)
        .await?;

    for u in &s.users {
        let Some(discord_id) = &u.discord_id else { continue };
        let id = Uuid::new_v4();
        let name = u.discord_username.as_ref().or(u.username.as_ref()).unwrap_or(discord_id);
        sqlx::query!("insert into users (id, discord_id, discord_username) values ($1, $2, $3)", id, discord_id, name)
            .execute(&mut *tx)
            .await?;
        mapping.push(("user", u.id, id));
    }

    let mut seasons: HashMap<i64, (Uuid, Date)> = HashMap::new();
    for se in &s.seasons {
        let first_monday = match (field(d, &format!("season:{}", se.id), "first_monday").and_then(Value::as_str), se.start_date) {
            (Some(m), _) => m.parse().context("premier lundi décidé illisible")?,
            (None, Some(start)) => monday_on_or_before(start),
            (None, None) => bail!("saison sans date de début ni décision"),
        };
        let id = Uuid::new_v4();
        sqlx::query!(
            "insert into seasons (id, organization_id, league_id, name, status, first_monday, catchup_weeks)
             values ($1, $2, $3, $4, 'finished', $5, 1)",
            id,
            org,
            league,
            se.name,
            SqlDate::from(first_monday) as _
        )
        .execute(&mut *tx)
        .await?;
        seasons.insert(se.id, (id, first_monday));
        mapping.push(("season", se.id, id));
    }

    let mut divisions: HashMap<i64, Uuid> = HashMap::new();
    for dv in &s.divisions {
        let Some(season) = dv.season_id else { continue };
        let decided = field(d, &format!("division:{}", dv.id), "rank").and_then(Value::as_i64);
        let r = decided.or_else(|| rank(&dv.name)).context("division sans rang")?;
        let id = Uuid::new_v4();
        sqlx::query!(
            "insert into divisions (id, organization_id, season_id, rank, name) values ($1, $2, $3, $4, $5)",
            id,
            org,
            seasons.get(&season).context("division rattachée à une saison inconnue")?.0,
            i32::try_from(r)?,
            dv.name
        )
        .execute(&mut *tx)
        .await?;
        divisions.insert(dv.id, id);
        mapping.push(("division", dv.id, id));
    }

    // Équipes canoniques (fusions par la casse et `merge` déjà appliquées par `analyze`), hors exclusions, `rename` décidé.
    let excluded = excluded_teams(d, n);
    let mut names = n.team_names.clone();
    for (key, x) in &d.decisions {
        let Some(rename) = x.fields.get("rename").and_then(Value::as_object).filter(|_| key.starts_with("team-case:")) else {
            continue;
        };
        for (id, name) in rename {
            if let (Some(slot), Some(name)) = (id.parse().ok().and_then(|id: i64| names.get_mut(&id)), name.as_str()) {
                *slot = name.to_string();
            }
        }
    }
    let mut teams: HashMap<i64, Uuid> = HashMap::new();
    for (canon, name) in names.iter().filter(|(c, _)| !excluded.contains(c)) {
        let id = Uuid::new_v4();
        sqlx::query!("insert into teams (id, organization_id, name) values ($1, $2, $3)", id, org, name)
            .execute(&mut *tx)
            .await?;
        teams.insert(*canon, id);
    }
    // Une équipe absorbée pointe vers l'uuid de l'équipe canonique.
    for t in &s.teams {
        if let Some(id) = n.team_of.get(&t.id).and_then(|c| teams.get(c)) {
            mapping.push(("team", t.id, *id));
        }
    }

    // Inscriptions : couples (saison, équipe) des matchs importés et des lignes `registration` (sans filtre de statut).
    let season_of = |division: Option<i64>| s.season_of_division(division).context("match sans saison");
    let mut pairs: BTreeMap<(i64, i64), (BTreeSet<i64>, Option<DateTime>)> = BTreeMap::new();
    for g in &n.games {
        let (se, dv) = (season_of(g.division_id)?, g.division_id.context("match sans division")?);
        for t in [g.team1, g.team2] {
            pairs.entry((se, t)).or_default().0.insert(dv);
        }
    }
    for r in &s.registrations {
        let Some(&t) = n.team_of.get(&r.team_id).filter(|t| !excluded.contains(t)) else { continue };
        let created = &mut pairs.entry((r.season_id, t)).or_default().1;
        *created = match (*created, r.created_at) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
    }
    let mut season_teams: HashMap<(i64, i64), Uuid> = HashMap::new();
    for (&(se, t), (played_in, created)) in &pairs {
        let decided = field(d, &format!("season-team:{t}:{se}"), "division").and_then(Value::as_i64);
        let division = match (decided, played_in.len()) {
            (Some(dv), _) => Some(dv),
            (None, 0) => None,
            (None, 1) => played_in.first().copied(),
            (None, _) => bail!("équipe dans deux divisions d'une saison, sans décision"),
        };
        let id = Uuid::new_v4();
        sqlx::query!(
            "insert into season_teams (id, organization_id, season_id, team_id, division_id, created_at)
             values ($1, $2, $3, $4, $5, coalesce($6, now()))",
            id,
            org,
            seasons.get(&se).context("inscription à une saison inconnue")?.0,
            *teams.get(&t).context("inscription d'une équipe non importée")?,
            division.map(|dv| divisions.get(&dv).copied().context("division inconnue")).transpose()?,
            local(*created)? as _
        )
        .execute(&mut *tx)
        .await?;
        season_teams.insert((se, t), id);
    }

    // Semaines 1..max(index) de chaque division qui a au moins un match importé.
    let mut last_week: BTreeMap<i64, i64> = BTreeMap::new();
    for g in &n.games {
        let (dv, w) = (g.division_id.context("match sans division")?, g.week.context("match sans semaine")?);
        let e = last_week.entry(dv).or_default();
        *e = (*e).max(w);
    }
    let mut weeks: HashMap<(i64, i64), Uuid> = HashMap::new();
    for (&dv, &max) in &last_week {
        let first_monday = seasons[&season_of(Some(dv))?].1;
        let bounds = build_season_weeks(&first_monday.to_string(), i32::try_from(max)?, 1, TIMEZONE)?;
        for b in bounds.iter().filter(|b| !b.is_catchup) {
            let id = Uuid::new_v4();
            sqlx::query!(
                "insert into weeks (id, organization_id, division_id, index, starts_at, ends_at, kind, map_mode)
                 values ($1, $2, $3, $4, $5, $6, 'regular', 'imposed')",
                id,
                org,
                divisions[&dv],
                b.index,
                ts(b.starts_at) as _,
                ts(b.ends_at) as _
            )
            .execute(&mut *tx)
            .await?;
            weeks.insert((dv, i64::from(b.index)), id);
        }
    }

    let games: HashMap<i64, &Game> = s.games.iter().map(|g| (g.id, g)).collect();
    for g in &n.games {
        let old = games[&g.id];
        let (dv, week, se) =
            (g.division_id.context("match sans division")?, g.week.context("match sans semaine")?, season_of(g.division_id)?);
        let (status, score, loser) = match outcome(old, d.decisions.get(&format!("match:{}", g.id)))? {
            Outcome::Validated(a, b) => ("validated", Some((a, b)), None),
            Outcome::Forfeit(side) => ("forfeit", None, Some(side)),
            Outcome::Unplayed => ("unscheduled", None, None),
        };
        let id = Uuid::new_v4();
        sqlx::query!(
            "insert into matches (id, organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id, kind,
                                  status, scheduled_at, forfeit_loser, historical_score_a, historical_score_b)
             values ($1, $2, $3, $4, $4, $5, $6, 'regular', $7::text::match_status, $8, $9, $10, $11)",
            id,
            org,
            divisions[&dv],
            weeks[&(dv, week)],
            season_teams[&(se, g.team1)],
            season_teams[&(se, g.team2)],
            status,
            local(old.date)? as _,
            loser,
            score.map(|s| s.0),
            score.map(|s| s.1)
        )
        .execute(&mut *tx)
        .await?;
        mapping.push(("match", g.id, id));
    }

    for &(entity, legacy_id, new_id) in mapping.iter().filter(|m| m.0 != "match") {
        sqlx::query!(
            "insert into legacy_ids (organization_id, entity, legacy_id, new_id) values ($1, $2, $3, $4)",
            org,
            entity,
            i32::try_from(legacy_id)?,
            new_id
        )
        .execute(&mut *tx)
        .await?;
    }
    Ok(Written { org, mapping, seasons: seasons.iter().map(|(k, v)| (*k, v.0)).collect(), season_teams })
}

/// Contrôles de comptage (#51) : chaque ancienne ligne est importée ou comptée à part, une seule fois.
async fn counts(
    tx: &mut PgConnection,
    s: &LegacySnapshot,
    d: &Decisions,
    n: &Normalized,
    mapping: &Mapping,
    h: &History,
) -> anyhow::Result<Counts> {
    let db = sqlx::query!(
        r#"select (select count(*) from organizations) as "organizations!", (select count(*) from leagues) as "leagues!",
                  (select count(*) from users) as "users!", (select count(*) from seasons) as "seasons!",
                  (select count(*) from divisions) as "divisions!", (select count(*) from teams) as "teams!",
                  (select count(*) from season_teams) as "season_teams!", (select count(*) from weeks) as "weeks!",
                  (select count(*) from matches) as "matches!", (select count(*) from games) as "games!",
                  (select count(*) from matches where status = 'validated') as "validated!",
                  (select count(*) from matches where status = 'forfeit') as "forfeit!",
                  (select count(*) from matches where status = 'unscheduled') as "unscheduled!",
                  (select count(*) from legacy_ids where entity = 'season') as "li_season!",
                  (select count(*) from legacy_ids where entity = 'division') as "li_division!",
                  (select count(*) from legacy_ids where entity = 'team') as "li_team!",
                  (select count(*) from legacy_ids where entity = 'user') as "li_user!",
                  (select count(*) from roster_entries) as "roster_entries!", (select count(*) from postponements) as "postponements!",
                  (select count(*) from disputes) as "disputes!", (select count(*) from slot_proposals) as "slot_proposals!""#
    )
    .fetch_one(&mut *tx)
    .await?;

    let len = |n: usize| n as i64;
    let decided =
        |a: &str| len(d.decisions.iter().filter(|(k, x)| k.starts_with("match:") && x.action.as_deref() == Some(a)).count());
    let excluded = excluded_teams(d, n);
    let canon = |id: i64| n.team_of.get(&id).copied().unwrap_or(id);
    let teams_excluded = len(s.teams.iter().filter(|t| excluded.contains(&canon(t.id))).count());
    let teams_absorbed = len(s.teams.iter().filter(|t| canon(t.id) != t.id && !excluded.contains(&canon(t.id))).count());
    let conform: Vec<&Game> = s.games.iter().filter(|g| !d.decisions.contains_key(&format!("match:{}", g.id))).collect();
    let conform_forfeit = len(conform.iter().filter(|g| g.is_forfeit).count());
    let (historical, forfeit, unplayed, excluded_games) =
        (decided("historical"), decided("forfeit"), decided("unplayed"), decided("exclude"));
    let without_discord = len(s.users.iter().filter(|u| u.discord_id.is_none()).count());
    let mut pairs: BTreeSet<(i64, i64)> = n.registrations.iter().filter(|(_, t)| !excluded.contains(t)).copied().collect();
    for g in &n.games {
        if let Some(se) = s.season_of_division(g.division_id) {
            pairs.extend([(se, g.team1), (se, g.team2)]);
        }
    }
    let mapped = |e: &str| len(mapping.iter().filter(|m| m.0 == e).count());

    // #52 : rosters, reports, litiges et propositions de créneau.
    let users = history::ids(mapping, "user");
    let teams_new = history::ids(mapping, "team");
    let imported_games = history::ids(mapping, "match");
    let played = history::played_seasons(s, d, n);
    let kept_elsewhere = |team: i64, user: i64, se: i64| history::kept_team(d, user, se).is_some_and(|k| k != team);
    // Paires (utilisateur, équipe) effectivement copiées dans au moins une saison, relues dans la base.
    let copied: BTreeSet<(Uuid, Uuid)> = sqlx::query!(
        r#"select distinct re.user_id as "user_id!", st.team_id as "team_id!"
           from roster_entries re join season_teams st on st.id = re.season_team_id"#
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(|r| (r.user_id, r.team_id))
    .collect();
    let (mut tm_copied, mut tm_no_discord, mut tm_team_excluded, mut tm_no_season, mut tm_keep_in) = (0, 0, 0, 0, 0);
    for m in &s.members {
        let team = canon(m.team_id);
        let Some(&user) = users.get(&m.user_id) else {
            tm_no_discord += 1;
            continue;
        };
        if excluded.contains(&team) {
            tm_team_excluded += 1;
        } else if !played.contains_key(&team) {
            tm_no_season += 1;
        } else if played[&team].iter().all(|&se| kept_elsewhere(team, m.user_id, se)) {
            tm_keep_in += 1;
        } else if teams_new.get(&team).is_some_and(|t| copied.contains(&(user, *t))) {
            tm_copied += 1;
        }
    }
    let roster_expected = len(played
        .iter()
        .map(|(&team, seasons)| n.members.range((team, i64::MIN)..=(team, i64::MAX)).count() * seasons.len())
        .sum::<usize>())
        - h.roster_removed_by_keep_in;
    let not_imported = |game_id: i64| !imported_games.contains_key(&game_id);
    let reports_excluded = len(s.reports.iter().filter(|r| not_imported(r.game_id)).count());
    let contests_excluded = len(s.contests.iter().filter(|c| not_imported(c.game_id)).count());
    let proposals_excluded = len(s.proposals.iter().filter(|p| not_imported(p.game_id)).count());
    let proposals_no_discord =
        len(s.proposals.iter().filter(|p| !not_imported(p.game_id) && !users.contains_key(&p.proposer_id)).count());
    let read = |t: &str| s.rows_read.get(t).copied().unwrap_or(0);
    let contested = |game_result: bool| len(s.contests.iter().filter(|c| c.from_game_result == game_result).count());
    // Un capitaine désigné par `team.captain_user_id` hors de `team_member` : pas de ligne de roster.
    let captains_outside = len(s
        .teams
        .iter()
        .filter(|t| {
            t.captain_user_id.is_some_and(|u| !s.members.iter().any(|m| m.user_id == u && canon(m.team_id) == canon(t.id)))
        })
        .count());

    let check = |controle, attendu, obtenu| Check { controle, attendu, obtenu };
    let controles = vec![
        check("users = importés + sans discord_id", len(s.users.len()), db.users + without_discord),
        check("season = seasons", len(s.seasons.len()), db.seasons),
        check(
            "division = divisions + sans saison",
            len(s.divisions.len()),
            db.divisions + len(s.divisions.iter().filter(|x| x.season_id.is_none()).count()),
        ),
        check("team = teams + absorbées + exclues", len(s.teams.len()), db.teams + teams_absorbed + teams_excluded),
        check("game = matches + exclus", len(s.games.len()), db.matches + excluded_games),
        check(
            "matches = conformes + historical + forfeit + unplayed",
            len(conform.len()) + historical + forfeit + unplayed,
            db.matches,
        ),
        check("matches validated", len(conform.len()) - conform_forfeit + historical, db.validated),
        check("matches forfeit", conform_forfeit + forfeit, db.forfeit),
        check("matches unscheduled", unplayed, db.unscheduled),
        check("games (manches) = 0", 0, db.games),
        check("registration + couples des matchs = season_teams", len(pairs.len()), db.season_teams),
        check(
            "team_member = copiés + sans discord_id + équipe exclue + sans saison jouée + keep_in",
            len(s.members.len()),
            tm_copied + tm_no_discord + tm_team_excluded + tm_no_season + tm_keep_in,
        ),
        check("roster_entries = membres × saisons jouées - keep_in", roster_expected, db.roster_entries),
        check(
            "match_report = postponements + sans inscription + exclus avec leur match",
            len(s.reports.len()),
            db.postponements + h.reports_without_registration + reports_excluded,
        ),
        check("contestations = disputes + exclues avec leur match", len(s.contests.len()), db.disputes + contests_excluded),
        check(
            "match_proposal = slot_proposals + proposeur sans discord_id + exclues avec leur match",
            len(s.proposals.len()),
            db.slot_proposals + proposals_no_discord + proposals_excluded,
        ),
        check("legacy_ids season = correspondance", mapped("season"), db.li_season),
        check("legacy_ids division = correspondance", mapped("division"), db.li_division),
        check("legacy_ids team = correspondance", mapped("team"), db.li_team),
        check("legacy_ids user = correspondance", mapped("user"), db.li_user),
    ];
    let lignes = BTreeMap::from([
        ("organizations", db.organizations),
        ("leagues", db.leagues),
        ("users", db.users),
        ("seasons", db.seasons),
        ("divisions", db.divisions),
        ("teams", db.teams),
        ("season_teams", db.season_teams),
        ("weeks", db.weeks),
        ("matches", db.matches),
        ("legacy_ids", db.li_season + db.li_division + db.li_team + db.li_user),
        ("equipes_absorbees", teams_absorbed),
        ("equipes_exclues", teams_excluded),
        ("matchs_exclus", excluded_games),
        ("utilisateurs_sans_discord_id", without_discord),
        ("roster_entries", db.roster_entries),
        ("postponements", db.postponements),
        ("disputes", db.disputes),
        ("slot_proposals", db.slot_proposals),
        ("team_member_copies", tm_copied),
        ("team_member_sans_discord_id", tm_no_discord),
        ("team_member_equipe_exclue", tm_team_excluded),
        ("team_member_equipe_sans_saison_jouee", tm_no_season),
        ("team_member_ecartes_par_keep_in", tm_keep_in),
        ("roster_entrees_retirees_par_keep_in", h.roster_removed_by_keep_in),
        ("capitaines_hors_team_member", captains_outside),
        ("match_report_sans_inscription", h.reports_without_registration),
        ("match_report_exclus_avec_leur_match", reports_excluded),
        ("contestations_exclues_avec_leur_match", contests_excluded),
        ("match_proposal_proposeur_sans_discord_id", proposals_no_discord),
        ("match_proposal_exclues_avec_leur_match", proposals_excluded),
        ("non_repris_player", read("player")),
        ("non_repris_transfer", read("transfer")),
        ("non_repris_push_subscription", read("push_subscription")),
        ("non_repris_team_stat", len(s.team_stat_ties.len())),
        ("non_repris_match_result_non_contestes", read("match_result") - contested(false)),
        ("non_repris_game_result_non_contestes", read("game_result") - contested(true)),
    ]);
    let ok = controles.iter().all(|c| c.attendu == c.obtenu);
    Ok(Counts { lignes, controles, ok })
}
