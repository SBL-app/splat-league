//! Clôture de saison (SPEC §10) : rapport, alerte d'égalité persistante, matchs de départage, passage en `finished`.

use serde_json::json;
use splat_core::time::{build_season_weeks, parse_monday};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::admin::{load_organization, load_season};
use crate::bot_events::enqueue_bot_event;
use crate::playoffs::bracket_state_on;
use crate::standings::{DivisionStandings, StandingLine, division_standings_on, final_standings_on};
use crate::{Db, Error, MatchKind, MatchStatus, Result, Season, SeasonKind, SeasonStatus, ts};

pub const TIE_DETECTED: &str = "season.tie_detected";

/// Match pas encore validé ni forfait.
#[derive(Debug, Clone)]
pub struct PendingMatch {
    pub id: Uuid,
    pub division_id: Uuid,
    pub week_index: i32,
    pub kind: MatchKind,
    pub status: MatchStatus,
    pub team_a: String,
    pub team_b: String,
}

impl PendingMatch {
    pub fn label(&self) -> String {
        format!("{} – {} (semaine {})", self.team_a, self.team_b, self.week_index)
    }
}

#[derive(Debug, Clone)]
pub struct DivisionClosing {
    pub standings: DivisionStandings,
    pub pending: Vec<PendingMatch>,
    /// Groupes d'équipes encore à égalité (`tied_needs_staff`), dans l'ordre du classement.
    pub ties: Vec<Vec<StandingLine>>,
    /// Playoffs prévus et pas encore démarrés : clore la saison y renonce.
    pub playoffs_not_started: bool,
    /// Classement de la division, playoffs compris (`standings` : phase régulière).
    pub final_rows: Vec<StandingLine>,
}

#[derive(Debug, Clone)]
pub struct ClosingReport {
    pub season: Season,
    pub divisions: Vec<DivisionClosing>,
}

/// Groupes d'égalité non résolue : lignes consécutives de même rang marquées `tied_needs_staff`.
pub fn tie_groups(rows: &[StandingLine]) -> Vec<Vec<StandingLine>> {
    let mut groups: Vec<Vec<StandingLine>> = vec![];
    for l in rows.iter().filter(|l| l.row.tied_needs_staff) {
        match groups.last_mut() {
            Some(g) if g[0].row.rank == l.row.rank => g.push(l.clone()),
            _ => groups.push(vec![l.clone()]),
        }
    }
    groups
}

/// Matchs non terminés des divisions (hors pré-saison) de la saison, tous types confondus.
async fn pending_matches(conn: &mut PgConnection, season_id: Uuid) -> Result<Vec<PendingMatch>> {
    Ok(sqlx::query_as!(
        PendingMatch,
        r#"select m.id, m.division_id, w.index as week_index, m.kind as "kind: _", m.status as "status: _",
                  ta.name as team_a, tb.name as team_b
           from matches m
           join divisions d on d.id = m.division_id
           join weeks w on w.id = m.week_id
           join season_teams sa on sa.id = m.team_a_id join teams ta on ta.id = sa.team_id
           join season_teams sb on sb.id = m.team_b_id join teams tb on tb.id = sb.team_id
           where d.season_id = $1 and d.kind = 'division' and m.status not in ('validated', 'forfeit')
           order by d.rank, w.index, m.created_at, m.id"#,
        season_id
    )
    .fetch_all(conn)
    .await?)
}

/// Rapport de clôture par division : matchs non terminés et égalités non tranchées. Pour une saison en cours, une division
/// sans match en attente émet `season.tie_detected` une seule fois par groupe à égalité (rejeu sans effet).
pub async fn season_closing_report(db: &Db, season_id: Uuid) -> Result<ClosingReport> {
    let mut conn = db.acquire().await?;
    let season = load_season(&mut conn, season_id).await?;
    let pending = pending_matches(&mut conn, season_id).await?;
    let ids = sqlx::query_scalar!("select id from divisions where season_id = $1 and kind = 'division' order by rank", season_id)
        .fetch_all(&mut *conn)
        .await?;
    let mut divisions = vec![];
    for id in ids {
        let Some(standings) = division_standings_on(&mut conn, id).await? else { continue };
        // Un tournoi n'a pas de phase régulière à départager.
        let ties = if season.kind == SeasonKind::Tournament { vec![] } else { tie_groups(&standings.rows) };
        let pending: Vec<_> = pending.iter().filter(|m| m.division_id == id).cloned().collect();
        let playoffs_not_started = bracket_state_on(&mut conn, id).await?.is_some_and(|s| !s.started());
        let final_rows = final_standings_on(&mut conn, id).await?.map(|s| s.rows).unwrap_or_default();
        divisions.push(DivisionClosing { standings, pending, ties, playoffs_not_started, final_rows });
    }
    drop(conn);
    if season.status == SeasonStatus::Running {
        for d in divisions.iter().filter(|d| d.pending.is_empty()) {
            for g in &d.ties {
                signal_tie(db, &season, d.standings.division.id, g).await?;
            }
        }
    }
    Ok(ClosingReport { season, divisions })
}

/// Enfile l'alerte si elle n'existe pas déjà pour cette division et ce groupe (`team_ids` : ids `season_teams` triés, le `team_id` de `StandingRow`).
async fn signal_tie(db: &Db, season: &Season, division_id: Uuid, group: &[StandingLine]) -> Result<()> {
    let mut team_ids: Vec<String> = group.iter().map(|l| l.row.team_id.to_string()).collect();
    team_ids.sort();
    let team_ids = json!(team_ids);
    let mut tx = db.begin().await?;
    // Sérialise les rapports concurrents d'une même division : un seul enfile.
    sqlx::query!("select id from divisions where id = $1 for update", division_id).fetch_one(&mut *tx).await?;
    let known = sqlx::query_scalar!(
        "select exists (select 1 from bot_events where kind = $1 and payload->>'division_id' = $2 and payload->'team_ids' = $3)",
        TIE_DETECTED,
        division_id.to_string(),
        team_ids
    )
    .fetch_one(&mut *tx)
    .await?;
    if known != Some(true) {
        let payload = json!({ "season_id": season.id, "division_id": division_id, "team_ids": team_ids });
        enqueue_bot_event(&mut tx, season.organization_id, TIE_DETECTED, &payload).await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Crée une semaine de départage (index suivant le dernier, du lundi `starts_on` au dimanche dans le fuseau de
/// l'organisation) et ses matchs `tiebreak` non planifiés. Chaque paire doit venir d'un même groupe à égalité.
/// Paires dédupliquées (`(a, b)` = `(b, a)`) ; une paire qui a déjà un départage non terminé est ignorée, et s'il n'en
/// reste aucune : `TiebreakExists` sans rien créer (double envoi du formulaire).
/// `staff_user_id` n'est pas historisé (pas de colonne sur `matches`). Renvoie l'id de la semaine.
pub async fn create_tiebreak_matches(
    db: &Db,
    division_id: Uuid,
    pairs: &[(Uuid, Uuid)],
    starts_on: &str,
    _staff_user_id: Uuid,
) -> Result<Uuid> {
    parse_monday(starts_on).map_err(|_| Error::NotAMonday(starts_on.into()))?;
    if pairs.is_empty() {
        return Err(Error::InvalidSetting("au moins une paire d'équipes".into()));
    }
    let mut tx = db.begin().await?;
    let season_id = sqlx::query_scalar!("select season_id from divisions where id = $1 and kind = 'division'", division_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::DivisionNotFound)?;
    // Verrou de la saison : sérialise avec `finish_season` et entre créations (index de semaine).
    sqlx::query!("select id from seasons where id = $1 for update", season_id).fetch_one(&mut *tx).await?;
    let season = load_season(&mut tx, season_id).await?;
    if season.status != SeasonStatus::Running {
        return Err(Error::SeasonNotEditable(season.status));
    }
    season.ensure_not_tournament()?;
    let standings = division_standings_on(&mut tx, division_id).await?.ok_or(Error::DivisionNotFound)?;
    let groups = tie_groups(&standings.rows);
    let same_group =
        |a: Uuid, b: Uuid| groups.iter().any(|g| g.iter().any(|l| l.row.team_id == a) && g.iter().any(|l| l.row.team_id == b));
    if pairs.iter().any(|&(a, b)| a == b || !same_group(a, b)) {
        return Err(Error::NotTied);
    }
    let existing = sqlx::query!(
        "select team_a_id, team_b_id from matches
         where division_id = $1 and kind = 'tiebreak' and status not in ('validated', 'forfeit')",
        division_id
    )
    .fetch_all(&mut *tx)
    .await?;
    let norm = |a: Uuid, b: Uuid| if a < b { (a, b) } else { (b, a) };
    let mut todo: Vec<(Uuid, Uuid)> = vec![];
    for &(a, b) in pairs {
        let p = norm(a, b);
        if !todo.iter().any(|&(x, y)| norm(x, y) == p) && !existing.iter().any(|m| norm(m.team_a_id, m.team_b_id) == p) {
            todo.push((a, b));
        }
    }
    if todo.is_empty() {
        return Err(Error::TiebreakExists);
    }
    let tz = load_organization(&mut tx, season.organization_id).await?.timezone;
    let bounds = build_season_weeks(starts_on, 1, 0, &tz).map_err(|e| Error::InvalidSetting(e.to_string()))?;
    let index = sqlx::query_scalar!("select coalesce(max(index), 0) + 1 from weeks where division_id = $1", division_id)
        .fetch_one(&mut *tx)
        .await?
        .unwrap_or(1);
    let week_id = sqlx::query_scalar!(
        "insert into weeks (organization_id, division_id, index, starts_at, ends_at, kind)
         values ($1, $2, $3, $4, $5, 'tiebreak') returning id",
        season.organization_id,
        division_id,
        index,
        ts(bounds[0].starts_at) as _,
        ts(bounds[0].ends_at) as _
    )
    .fetch_one(&mut *tx)
    .await?;
    for &(a, b) in &todo {
        sqlx::query!(
            "insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id, kind)
             values ($1, $2, $3, $3, $4, $5, 'tiebreak')",
            season.organization_id,
            division_id,
            week_id,
            a,
            b
        )
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(week_id)
}

/// Passe une saison en cours à `finished`. Refuse s'il reste un match non terminé ou, dans des playoffs démarrés, pas encore
/// créé (`SeasonNotFinished`, avec la liste) ;
/// une égalité non tranchée ne bloque pas (rang partagé accepté par le staff).
pub async fn finish_season(db: &Db, season_id: Uuid, _now: jiff::Timestamp) -> Result<Season> {
    let mut tx = db.begin().await?;
    sqlx::query!("select id from seasons where id = $1 for update", season_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::SeasonNotFound)?;
    let mut season = load_season(&mut tx, season_id).await?;
    if season.status != SeasonStatus::Running {
        return Err(Error::InvalidTransition(format!("{:?} -> Finished", season.status)));
    }
    let mut pending: Vec<String> = pending_matches(&mut tx, season_id).await?.iter().map(PendingMatch::label).collect();
    let divisions =
        sqlx::query!("select id, name from divisions where season_id = $1 and kind = 'division' order by rank", season_id)
            .fetch_all(&mut *tx)
            .await?;
    for d in divisions {
        if bracket_state_on(&mut tx, d.id).await?.is_some_and(|s| s.started() && s.match_ids.contains(&None)) {
            pending.push(format!("{} (playoffs à terminer)", d.name));
        }
    }
    if !pending.is_empty() {
        return Err(Error::SeasonNotFinished(pending));
    }
    sqlx::query!("update seasons set status = 'finished' where id = $1", season_id).execute(&mut *tx).await?;
    tx.commit().await?;
    season.status = SeasonStatus::Finished;
    Ok(season)
}
