//! Playoffs d'une division (v2).

use splat_core::playoffs::{PlayoffMatch, first_playoff_round, is_playoff_size, next_playoff_round, playoff_rounds};
use splat_core::schedule::Pairing;
use splat_core::standings::{PlayedMatch, compute_standings};
use splat_core::time::build_season_weeks;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::admin::{load_division, load_organization, load_season};
use crate::error::PlayoffsError as P;
use crate::match_scores::{division_matches, scores};
use crate::{Db, Error, MatchKind, Result, SeasonStatus, Week, WeekKind, ts};

async fn division_weeks(conn: &mut PgConnection, division_id: Uuid) -> Result<Vec<Week>> {
    Ok(sqlx::query_as!(
        Week,
        r#"select id, organization_id, division_id, index, starts_at as "starts_at: _", ends_at as "ends_at: _",
                  kind as "kind: _", map_mode as "map_mode: _", game0_mode, game0_stage, bans_per_turn
           from weeks where division_id = $1 order by index"#,
        division_id
    )
    .fetch_all(conn)
    .await?)
}

async fn season_team_ids(conn: &mut PgConnection, division_id: Uuid) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar!("select id from season_teams where division_id = $1 order by id", division_id).fetch_all(conn).await?)
}

/// Insère les matchs d'un tour de playoffs dans sa semaine, dans l'ordre du tableau.
async fn insert_round(conn: &mut PgConnection, week: &Week, round: i32, pairings: &[Pairing<Uuid>]) -> Result<()> {
    for (position, p) in pairings.iter().enumerate() {
        sqlx::query!(
            "insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id, kind,
                                  playoff_round, playoff_position)
             values ($1, $2, $3, $3, $4, $5, 'playoff', $6, $7)",
            week.organization_id,
            week.division_id,
            week.id,
            p.home,
            p.away,
            round,
            position as i32
        )
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// Configure les playoffs d'une division (top N, `None` = désactivés), jusqu'au démarrage des playoffs.
pub async fn set_division_playoffs(db: &Db, division_id: Uuid, teams: Option<i32>) -> Result<()> {
    let mut tx = db.begin().await?;
    load_division(&mut tx, division_id).await?;
    if division_weeks(&mut tx, division_id).await?.iter().any(|w| w.kind == WeekKind::Playoff) {
        return Err(Error::Playoffs(P::AlreadyStarted));
    }
    if let Some(n) = teams {
        if !is_playoff_size(n as usize) {
            return Err(Error::Playoffs(P::InvalidSize));
        }
        if n as usize > season_team_ids(&mut tx, division_id).await?.len() {
            return Err(Error::Playoffs(P::NotEnoughTeams));
        }
    }
    sqlx::query!("update divisions set playoff_teams = $2 where id = $1", division_id, teams).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

/// Clôture de la saison régulière : crée les log₂ N semaines de playoffs après les semaines existantes
/// (rattrapage, départage) et le premier tour, seedé sur le classement final. Renvoie (semaines, matchs).
pub async fn start_playoffs(db: &Db, division_id: Uuid) -> Result<(usize, usize)> {
    let mut tx = db.begin().await?;
    let division = load_division(&mut tx, division_id).await?;
    let season = load_season(&mut tx, division.season_id).await?;
    let tz = load_organization(&mut tx, season.organization_id).await?.timezone;
    if season.status != SeasonStatus::Running {
        return Err(Error::Playoffs(P::SeasonNotRunning));
    }
    let n = division.playoff_teams.map(|n| n as usize).filter(|n| is_playoff_size(*n)).ok_or(Error::Playoffs(P::Disabled))?;
    let existing = division_weeks(&mut tx, division_id).await?;
    if existing.iter().any(|w| w.kind == WeekKind::Playoff) {
        return Err(Error::Playoffs(P::AlreadyStarted));
    }
    let ms = division_matches(&mut tx, division_id).await?;
    if !ms.iter().all(|m| m.is_concluded()) {
        return Err(Error::Playoffs(P::RegularSeasonNotOver));
    }
    let team_ids = season_team_ids(&mut tx, division_id).await?;
    let by_id = scores(&mut tx, &ms).await?;
    let played: Vec<_> = ms
        .iter()
        .map(|m| PlayedMatch {
            kind: m.kind.to_core(),
            team_a: m.team_a_id,
            team_b: m.team_b_id,
            score_a: by_id[&m.id].a,
            score_b: by_id[&m.id].b,
        })
        .collect();
    let standings = compute_standings(&team_ids, &played).map_err(|e| Error::Import(e.to_string()))?;
    let ranked: Vec<(Uuid, usize)> = standings.iter().map(|r| (r.team_id, r.rank)).collect();
    let first = first_playoff_round(&ranked, n)?;

    // ponytail: suppose les semaines consécutives depuis first_monday (index i = lundi + i-1 semaines) ;
    // on réutilise le calcul de bornes DST-safe et on garde les k semaines suivant la dernière.
    let last_index = existing.last().map_or(0, |w| w.index);
    let rounds = playoff_rounds(n) as i32;
    let bounds = build_season_weeks(&season.first_monday_str(), last_index + rounds - 1, 1, &tz)
        .map_err(|e| Error::InvalidSetting(e.to_string()))?;
    let mut first_week = None;
    for b in &bounds[last_index as usize..] {
        let id = sqlx::query_scalar!(
            "insert into weeks (organization_id, division_id, index, starts_at, ends_at, kind)
             values ($1, $2, $3, $4, $5, 'playoff') returning id",
            season.organization_id,
            division_id,
            b.index,
            ts(b.starts_at) as _,
            ts(b.ends_at) as _
        )
        .fetch_one(&mut *tx)
        .await?;
        first_week.get_or_insert(id);
    }
    let week = crate::week_config::load_week(&mut tx, first_week.expect("au moins une semaine")).await?.expect("semaine créée");
    insert_round(&mut tx, &week, 1, &first).await?;
    tx.commit().await?;
    Ok((rounds as usize, first.len()))
}

/// Divisions dont les playoffs sont en cours : semaines de playoffs créées, saison en cours, finale pas encore créée
/// (une semaine de playoffs par tour : le tour de la finale est leur nombre).
pub async fn divisions_in_playoffs(db: &Db) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar!(
        "select d.id from divisions d join seasons s on s.id = d.season_id
         where s.status = 'running' and exists (select 1 from weeks w where w.division_id = d.id and w.kind = 'playoff')
           and not exists (select 1 from matches m where m.division_id = d.id and m.kind = 'playoff'
                           and m.playoff_round >= (select count(*) from weeks w where w.division_id = d.id and w.kind = 'playoff'))
         order by d.id"
    )
    .fetch_all(db)
    .await?)
}

/// À appeler après chaque validation ou forfait d'un match de playoffs : crée le tour suivant quand le tour courant
/// est complet. Idempotent. Renvoie le nombre de matchs créés.
pub async fn advance_playoffs(db: &Db, division_id: Uuid) -> Result<usize> {
    let mut tx = db.begin().await?;
    // Sérialise les appels concurrents (staff et tâche du bot) : le second voit le tour créé et ne fait rien. Même
    // verrou que les corrections du staff (`scores::lock_playoff_division`), pris avant tout verrou de match.
    sqlx::query!("select id from divisions where id = $1 for no key update", division_id).fetch_one(&mut *tx).await?;
    let ms: Vec<_> = division_matches(&mut tx, division_id).await?.into_iter().filter(|m| m.kind == MatchKind::Playoff).collect();
    let Some(round) = ms.iter().filter_map(|m| m.playoff_round).max() else { return Ok(0) };
    let current: Vec<_> = ms.into_iter().filter(|m| m.playoff_round == Some(round)).collect();
    let by_id = scores(&mut tx, &current).await?;
    let matches: Vec<PlayoffMatch<Uuid>> = current
        .iter()
        .map(|m| PlayoffMatch {
            pairing: Pairing { home: m.team_a_id, away: m.team_b_id },
            winner: by_id.get(&m.id).map(|s| s.winner),
        })
        .collect();
    let Some(next) = next_playoff_round(&matches).filter(|n| !n.is_empty()) else { return Ok(0) };
    let weeks: Vec<Week> =
        division_weeks(&mut tx, division_id).await?.into_iter().filter(|w| w.kind == WeekKind::Playoff).collect();
    let week = weeks.get(round as usize).ok_or_else(|| Error::InvalidSetting("semaine de playoffs manquante".into()))?;
    insert_round(&mut tx, week, round + 1, &next).await?;
    tx.commit().await?;
    Ok(next.len())
}
