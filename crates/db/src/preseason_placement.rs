//! Éligibilité à la saison régulière après la pré-saison et forçage par l'admin (SPEC §16). Le placement est dans
//! [`crate::second_seeding`].

use splat_core::roster::ROSTER_MIN;
use splat_core::swiss::eligibility::{EligibilityInput, EligibilityVerdict, check_preseason_eligibility};
use splat_core::swiss::seeding::default_min_preseason_matches;
use uuid::Uuid;

use crate::admin::load_season;
use crate::{Db, Error, Result, SeasonStatus};

/// Effet d'un appel à [`crate::second_seeding::validate_second_seeding`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlacementOutcome {
    /// Équipes placées (ou déplacées) dans une division.
    pub placed: usize,
    /// Équipes remises « à placer ».
    pub unplaced: usize,
    /// Divisions (id, nom) hors du nouveau découpage, par rang. Vides mais conservées : à
    /// supprimer à la main, une saison ne démarre pas avec une division vide.
    pub empty_divisions: Vec<(Uuid, String)>,
}

/// Minimum de matchs : 0 si la pré-saison n'est pas obligatoire, ⌈semaines / 2⌉ si aucun n'est configuré.
pub(crate) fn required_matches(weeks: i32, required: bool, min_matches: Option<i32>) -> i64 {
    match (required, min_matches) {
        (false, _) => 0,
        (true, Some(m)) => m as i64,
        (true, None) => default_min_preseason_matches(weeks as usize) as i64,
    }
}

pub(crate) fn eligibility_of(
    roster_size: i64,
    played_matches: i64,
    min_matches: i64,
    forced: bool,
) -> Result<EligibilityVerdict> {
    check_preseason_eligibility(&EligibilityInput { registered: true, roster_size, played_matches, min_matches, forced })
        .map_err(|e| Error::InvalidSetting(e.to_string()))
}

/// Forçage d'éligibilité par l'admin (#6 US 19) : contourne le minimum de matchs, pas le roster minimum.
/// Équipe de `season_id`, saison en brouillon ou en inscription.
pub async fn set_preseason_eligibility_override(
    db: &Db,
    season_id: Uuid,
    season_team_id: Uuid,
    forced: bool,
    by_user_id: Uuid,
) -> Result<()> {
    let mut tx = db.begin().await?;
    let season = load_season(&mut tx, season_id).await?;
    if !matches!(season.status, SeasonStatus::Draft | SeasonStatus::Registration) {
        return Err(Error::SeasonNotEditable(season.status));
    }
    if forced {
        // Le forçage ne contourne que le minimum de matchs : inutile (et trompeur) sous le roster minimum.
        let size = sqlx::query_scalar!(
            r#"select (select count(*) from roster_entries re where re.season_team_id = st.id and re.left_at is null) as "n!"
               from season_teams st where st.id = $1 and st.season_id = $2"#,
            season_team_id,
            season_id
        )
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::UnknownSeasonTeam(season_team_id))?;
        if size < ROSTER_MIN {
            return Err(Error::RosterTooSmall { season_team_id, size });
        }
    }
    let n = sqlx::query!(
        "update season_teams set preseason_forced = $3,
                preseason_forced_by = case when $3 then $4::uuid end,
                preseason_forced_at = case when $3 then now() end
         where id = $1 and season_id = $2",
        season_team_id,
        season_id,
        forced,
        by_user_id
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if n == 0 {
        return Err(Error::UnknownSeasonTeam(season_team_id));
    }
    tx.commit().await?;
    Ok(())
}
