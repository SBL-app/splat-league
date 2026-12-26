//! Génération du calendrier d'une division.

use splat_core::schedule::generate_round_robin;
use splat_core::time::build_season_weeks;
use uuid::Uuid;

use crate::admin::{load_division, load_organization, load_season, lock_season_registration};
use crate::{Db, Error, Result, SeasonStatus, WeekKind, ts};

/// Crée semaines (rondes + rattrapage) et matchs d'une division, en une transaction. Renvoie (semaines, matchs).
pub async fn generate_division_schedule(db: &Db, division_id: Uuid) -> Result<(usize, usize)> {
    let mut tx = db.begin().await?;
    let division = load_division(&mut tx, division_id).await?;
    lock_season_registration(&mut tx, division.season_id).await?;
    let season = load_season(&mut tx, division.season_id).await?;
    let org = load_organization(&mut tx, season.organization_id).await?;
    if !matches!(season.status, SeasonStatus::Draft | SeasonStatus::Registration) {
        return Err(Error::SeasonNotEditable(season.status));
    }
    season.ensure_not_tournament()?;
    let exists = sqlx::query_scalar!("select exists (select 1 from weeks where division_id = $1)", division_id)
        .fetch_one(&mut *tx)
        .await?;
    if exists == Some(true) {
        return Err(Error::ScheduleExists);
    }
    let teams = sqlx::query_scalar!("select id from season_teams where division_id = $1 order by created_at, id", division_id)
        .fetch_all(&mut *tx)
        .await?;
    crate::playoffs::check_size(division.playoffs(), teams.len())?;
    let rounds = generate_round_robin(&teams).map_err(|_| Error::NotEnoughTeams(teams.len()))?;
    let bounds = build_season_weeks(&season.first_monday_str(), rounds.len() as i32, season.catchup_weeks, &org.timezone)
        .map_err(|e| Error::InvalidSetting(e.to_string()))?;

    let mut matches = 0;
    for b in &bounds {
        let kind = if b.is_catchup { WeekKind::Catchup } else { WeekKind::Regular };
        let week_id = sqlx::query_scalar!(
            "insert into weeks (organization_id, division_id, index, starts_at, ends_at, kind)
             values ($1, $2, $3, $4, $5, $6) returning id",
            season.organization_id,
            division_id,
            b.index,
            ts(b.starts_at) as _,
            ts(b.ends_at) as _,
            kind as _
        )
        .fetch_one(&mut *tx)
        .await?;
        let Some(round) = rounds.get((b.index - 1) as usize) else { continue };
        for p in &round.pairings {
            sqlx::query!(
                "insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id)
                 values ($1, $2, $3, $3, $4, $5)",
                season.organization_id,
                division_id,
                week_id,
                p.home,
                p.away
            )
            .execute(&mut *tx)
            .await?;
            matches += 1;
        }
    }
    tx.commit().await?;
    Ok((bounds.len(), matches))
}
