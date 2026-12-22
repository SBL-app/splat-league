//! Fin de pré-saison : proposition de placement en divisions, validation du placement ajusté par l'admin et
//! forçage d'éligibilité (#6 US 15 à 19, #22). Les règles vivent dans `splat_core::swiss` : ce module lit la base,
//! appelle core et écrit via [`crate::placement`].

use std::collections::HashMap;

use splat_core::roster::ROSTER_MIN;
use splat_core::swiss::SwissStandingRow;
use splat_core::swiss::eligibility::{EligibilityInput, EligibilityVerdict, check_preseason_eligibility};
use splat_core::swiss::placement::{PlacementInput, PlacementStanding, propose_placement};
use splat_core::swiss::seeding::default_min_preseason_matches;
use splat_core::{Mode, Side, StageId};
use uuid::Uuid;

pub use splat_core::swiss::placement::PlacementProposal;

use crate::admin::load_season;
use crate::match_scores::{division_matches, games_of, scores};
use crate::placement::assign_in_tx;
pub use crate::preseason::PreviousPlacement;
use crate::preseason::{History, container_id, history, preseason_standings, previous_placements, swiss};
use crate::teams::{RosterMember, team_roster};
use crate::{Db, Error, Result, SeasonStatus, SqlDate};

/// Effet d'un appel à [`validate_season_placement`] ou [`crate::second_seeding::validate_second_seeding`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlacementOutcome {
    /// Équipes placées (ou déplacées) dans une division.
    pub placed: usize,
    /// Équipes remises « à placer ».
    pub unplaced: usize,
    /// Second seeding seulement : divisions (id, nom) hors du nouveau découpage, par rang. Vides mais conservées : à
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
            let min_matches = required_matches(rounds, s.preseason_required, s.preseason_min_matches);
            let h = match container_id(&mut conn, season_id).await? {
                Some(c) => history(&mut conn, c).await?,
                None => History::default(),
            };
            let ids: Vec<Uuid> = teams.iter().map(|t| t.id).collect();
            let rows = swiss(&ids, &h)?;
            let by_id: HashMap<Uuid, _> = teams.iter().map(|t| (t.id, t)).collect();
            let mut eligibility = HashMap::new();
            for r in &rows {
                let Some(t) = by_id.get(&r.team_id) else { continue };
                eligibility.insert(r.team_id, eligibility_of(t.size, r.played as i64, min_matches, t.preseason_forced)?);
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
    Ok(PlacementOutcome { placed, unplaced, ..Default::default() })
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

/// Équipes de `season_id` dont l'éligibilité est forcée (US 19).
pub async fn preseason_forced_teams(db: &Db, season_id: Uuid) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar!("select id from season_teams where season_id = $1 and preseason_forced", season_id)
        .fetch_all(db)
        .await?)
}

/// Panneau de détail d'une équipe sur l'écran de placement (#6 US 20 à 23). Scores et manches du point de vue de
/// l'équipe.
#[derive(Debug, Clone)]
pub struct PreseasonTeamDetail {
    pub season_team_id: Uuid,
    pub team_name: String,
    /// Ligne de l'équipe dans [`preseason_standings`] (US 20). `None` si elle n'y figure pas : roster sous le minimum
    /// et aucun match ni bye.
    pub standing: Option<SwissStandingRow<Uuid>>,
    /// Matchs et byes, triés par ronde (US 21, 22).
    pub matches: Vec<PreseasonTeamMatch>,
    /// Saison précédente de la ligue (US 23) ; `None` si l'équipe n'y était pas placée.
    pub previous: Option<PreviousPlacement>,
    /// Roster actuel (US 23).
    pub roster: Vec<RosterMember>,
}

#[derive(Debug, Clone)]
pub struct PreseasonTeamMatch {
    /// Ronde, 1-based.
    pub round: i32,
    pub status: PreseasonMatchStatus,
    /// `None` pour un bye.
    pub opponent: Option<PreseasonOpponent>,
    /// (équipe, adversaire), match joué seulement.
    pub score: Option<(i32, i32)>,
    /// Manches enregistrées, dans l'ordre ; vide sauf match joué.
    pub games: Vec<PreseasonGame>,
}

/// Joué = validé ou forfait (comme le classement suisse) ; tout autre état est « non joué ».
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreseasonMatchStatus {
    Played,
    NotPlayed,
    Bye,
}

#[derive(Debug, Clone)]
pub struct PreseasonOpponent {
    pub season_team_id: Uuid,
    pub team_name: String,
    /// Son rang suisse (`None` s'il est absent du classement).
    pub swiss_rank: Option<usize>,
    /// Sa division la saison précédente.
    pub previous: Option<PreviousPlacement>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreseasonGame {
    pub number: i32,
    pub mode: Mode,
    pub stage: StageId,
    /// Manche gagnée par l'équipe du panneau.
    pub won: bool,
}

/// Lecture seule. Erreurs : [`Error::UnknownSeasonTeam`] si l'équipe n'est pas inscrite à `season_id`,
/// [`Error::PreseasonMissing`] si la pré-saison n'a pas été créée.
pub async fn preseason_team_detail(db: &Db, season_id: Uuid, season_team_id: Uuid) -> Result<PreseasonTeamDetail> {
    // Jamais deux connexions du pool à la fois : celle-ci est rendue avant `preseason_standings`.
    let mut conn = db.acquire().await?;
    let s = sqlx::query!(
        r#"select s.league_id, s.first_monday as "first_monday: SqlDate" from season_teams st join seasons s on s.id = st.season_id
           where st.id = $1 and st.season_id = $2"#,
        season_team_id,
        season_id
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(Error::UnknownSeasonTeam(season_team_id))?;
    let container = container_id(&mut conn, season_id).await?.ok_or(Error::PreseasonMissing)?;
    drop(conn);
    let standings = preseason_standings(db, season_id).await?;
    let mut conn = db.acquire().await?;
    let previous = previous_placements(&mut conn, s.league_id, s.first_monday).await?;
    // season_team -> (équipe durable, nom)
    let teams: HashMap<Uuid, (Uuid, String)> = sqlx::query!(
        "select st.id, st.team_id, t.name from season_teams st join teams t on t.id = st.team_id where st.season_id = $1",
        season_id
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(|r| (r.id, (r.team_id, r.name)))
    .collect();
    let rounds: HashMap<Uuid, i32> = sqlx::query!("select id, index from weeks where division_id = $1", container)
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|w| (w.id, w.index))
        .collect();
    let previous_of = |st: Uuid| teams.get(&st).and_then(|(team, _)| previous.get(team)).cloned();

    let ms: Vec<_> = division_matches(&mut conn, container)
        .await?
        .into_iter()
        .filter(|m| m.team_a_id == season_team_id || m.team_b_id == season_team_id)
        .collect();
    let score = scores(&mut conn, &ms).await?;
    let played: Vec<Uuid> = score.keys().copied().collect();
    let mut games = if played.is_empty() { HashMap::new() } else { games_of(&mut conn, &played).await? };
    let mut matches: Vec<PreseasonTeamMatch> = ms
        .iter()
        .map(|m| {
            let home = m.team_a_id == season_team_id;
            let (me, opp) = if home { (Side::A, m.team_b_id) } else { (Side::B, m.team_a_id) };
            let sc = score.get(&m.id).map(|sc| if home { (sc.a, sc.b) } else { (sc.b, sc.a) });
            let mut gs: Vec<PreseasonGame> = if sc.is_some() { games.remove(&m.id).unwrap_or_default() } else { vec![] }
                .into_iter()
                .map(|g| PreseasonGame { number: g.number, mode: g.mode, stage: g.stage, won: g.winner == me })
                .collect();
            gs.sort_by_key(|g| g.number);
            // Incohérence de données (semaine hors du conteneur, adversaire d'une autre saison) : erreur, pas de défaut.
            Ok(PreseasonTeamMatch {
                round: *rounds.get(&m.week_id).ok_or(Error::WeekNotFound)?,
                status: if sc.is_some() { PreseasonMatchStatus::Played } else { PreseasonMatchStatus::NotPlayed },
                opponent: Some(PreseasonOpponent {
                    season_team_id: opp,
                    team_name: teams.get(&opp).ok_or(Error::UnknownSeasonTeam(opp))?.1.clone(),
                    swiss_rank: standings.iter().find(|r| r.team_id == opp).map(|r| r.rank),
                    previous: previous_of(opp),
                }),
                score: sc,
                games: gs,
            })
        })
        .collect::<Result<_>>()?;
    let byes = sqlx::query_scalar!(
        "select w.index from preseason_byes b join weeks w on w.id = b.week_id
         where w.division_id = $1 and b.season_team_id = $2 and w.published_at is not null",
        container,
        season_team_id
    )
    .fetch_all(&mut *conn)
    .await?;
    matches.extend(byes.into_iter().map(|round| PreseasonTeamMatch {
        round,
        status: PreseasonMatchStatus::Bye,
        opponent: None,
        score: None,
        games: vec![],
    }));
    matches.sort_by_key(|m| m.round);
    drop(conn);

    let roster = team_roster(db, season_team_id).await?;
    Ok(PreseasonTeamDetail {
        season_team_id,
        team_name: roster.team_name,
        standing: standings.into_iter().find(|r| r.team_id == season_team_id),
        matches,
        previous: previous_of(season_team_id),
        roster: roster.members,
    })
}
