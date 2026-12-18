//! Fin de pré-saison : proposition de placement en divisions, validation du placement ajusté par l'admin et
//! forçage d'éligibilité (#6 US 15 à 19, #22). Les règles vivent dans `splat_core::swiss` : ce module lit la base,
//! appelle core et écrit via [`crate::placement`].

use std::collections::HashMap;

use splat_core::swiss::eligibility::{EligibilityInput, EligibilityVerdict, check_preseason_eligibility};
use splat_core::swiss::placement::{PlacementInput, PlacementStanding, propose_placement};
use splat_core::swiss::seeding::default_min_preseason_matches;
use uuid::Uuid;

pub use splat_core::swiss::placement::PlacementProposal;

use crate::admin::load_season;
use crate::placement::assign_in_tx;
use crate::preseason::{History, container_id, history, swiss};
use crate::{Db, Error, Result, SeasonStatus};

/// Effet d'un appel à [`validate_season_placement`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlacementOutcome {
    /// Équipes placées (ou déplacées) dans une division.
    pub placed: usize,
    /// Équipes remises « à placer ».
    pub unplaced: usize,
}

/// Proposition de placement calculée depuis l'état de la pré-saison. Ne modifie rien.
/// `division_sizes` : taille de chaque division envisagée, index 0 = D1.
///
/// Minimum de matchs : `preseason_min_matches`, ou ⌈rondes / 2⌉ à défaut, si la pré-saison est obligatoire ;
/// aucun sinon. Saison sans pré-saison : toutes les équipes inscrites sont « à placer ».
pub async fn propose_season_placement(db: &Db, season_id: Uuid, division_sizes: &[usize]) -> Result<PlacementProposal<Uuid>> {
    let mut conn = db.acquire().await?;
    let s =
        sqlx::query!("select preseason_rounds, preseason_required, preseason_min_matches from seasons where id = $1", season_id)
            .fetch_optional(&mut *conn)
            .await?
            .ok_or(Error::SeasonNotFound)?;
    let teams = sqlx::query!(
        r#"select st.id, st.preseason_forced,
                  (select count(*) from roster_entries re where re.season_team_id = st.id and re.left_at is null) as "size!"
           from season_teams st where st.season_id = $1 order by st.created_at, st.id"#,
        season_id
    )
    .fetch_all(&mut *conn)
    .await?;

    let (standings, eligibility) = match s.preseason_rounds {
        // Pas de pré-saison : aucune référence de niveau, l'admin place à la main.
        None => (
            teams.iter().enumerate().map(|(i, t)| PlacementStanding { team_id: t.id, rank: i + 1, played: 0 }).collect(),
            teams.iter().map(|t| (t.id, EligibilityVerdict::Eligible { forced: false })).collect(),
        ),
        Some(rounds) => {
            let min_matches = match (s.preseason_required, s.preseason_min_matches) {
                (false, _) => 0,
                (true, Some(m)) => m as i64,
                (true, None) => default_min_preseason_matches(rounds as usize) as i64,
            };
            let h = match container_id(&mut conn, season_id).await? {
                Some(c) => history(&mut conn, c, None).await?,
                None => History::default(),
            };
            let ids: Vec<Uuid> = teams.iter().map(|t| t.id).collect();
            let rows = swiss(&ids, &h)?;
            let by_id: HashMap<Uuid, _> = teams.iter().map(|t| (t.id, t)).collect();
            let mut eligibility = HashMap::new();
            for r in &rows {
                let Some(t) = by_id.get(&r.team_id) else { continue };
                let verdict = check_preseason_eligibility(&EligibilityInput {
                    registered: true,
                    roster_size: t.size,
                    played_matches: r.played as i64,
                    min_matches,
                    forced: t.preseason_forced,
                })
                .map_err(|e| Error::InvalidSetting(e.to_string()))?;
                eligibility.insert(r.team_id, verdict);
            }
            let standings =
                rows.iter().map(|r| PlacementStanding { team_id: r.team_id, rank: r.rank, played: r.played }).collect();
            (standings, eligibility)
        }
    };
    propose_placement(&PlacementInput { standings, division_sizes: division_sizes.to_vec(), eligibility })
        .map_err(|e| Error::InvalidSetting(e.to_string()))
}

/// Applique le placement ajusté par l'admin (`season_teams.division_id`), tout ou rien.
/// `assignments` : (season_team_id, division_id) ; `None` = désinscrit de toute division (« à placer »). Les équipes
/// absentes de `assignments` ne sont pas touchées.
///
/// **Ni l'éligibilité ni la taille des divisions ne sont vérifiées** : la proposition n'est qu'indicative, l'admin a
/// le dernier mot (#6 US 16, 19). Seules limites : saison en brouillon ou en inscription, équipe et division de la
/// saison (jamais le conteneur de pré-saison), roster d'au moins `ROSTER_MIN` joueurs pour une équipe placée,
/// division sans calendrier.
pub async fn validate_season_placement(
    db: &Db,
    season_id: Uuid,
    assignments: &[(Uuid, Option<Uuid>)],
) -> Result<PlacementOutcome> {
    let mut tx = db.begin().await?;
    let season = load_season(&mut tx, season_id).await?;
    if !matches!(season.status, SeasonStatus::Draft | SeasonStatus::Registration) {
        return Err(Error::SeasonNotEditable(season.status));
    }
    let (placed, unplaced) = assign_in_tx(&mut tx, &season, assignments).await?;
    tx.commit().await?;
    Ok(PlacementOutcome { placed, unplaced })
}

/// Forçage d'éligibilité par l'admin (#6 US 19) : contourne le minimum de matchs, pas le roster minimum.
/// Même règles que [`validate_season_placement`] : équipe de `season_id`, saison en brouillon ou en inscription.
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
