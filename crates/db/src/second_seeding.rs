//! Comparaison du classement prévu et du classement actuel, puis validation du second seeding (SPEC §16, ADR 0004).
//!
//! Contrat : réservé au rôle admin, contrôlé par l'appelant. Rien de ce module n'est public.

use std::collections::{HashMap, HashSet};

use splat_core::preseason::eligibility::EligibilityVerdict;
use splat_core::preseason::rating::unexpected_results;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::admin::{create_division_on, load_season};
use crate::placement::assign_in_tx;
use crate::preseason::lock_season;
use crate::preseason_placement::{PlacementOutcome, eligibility_of, required_matches};
use crate::seeding::{check_split, check_version, current_standing, division_at, ensure_not_started, team_names};
use crate::{Db, Error, MatchOrigin, MatchStatus, Result, SeasonStatus, Ts, ts};

#[derive(Debug, Clone)]
pub struct SeedingComparison {
    /// Dans l'ordre du classement actuel.
    pub teams: Vec<ComparedTeam>,
    /// Équipes de la saison absentes du premier seeding : aucun match compté.
    pub unranked: Vec<UnrankedTeam>,
    /// Effectifs des divisions provisoires.
    pub division_sizes: Vec<usize>,
}

#[derive(Debug, Clone)]
pub struct UnrankedTeam {
    pub season_team_id: Uuid,
    pub ineligible: Option<String>,
    pub forced: bool,
}

#[derive(Debug, Clone)]
pub struct ComparedTeam {
    pub season_team_id: Uuid,
    pub team_name: String,
    pub elo: f64,
    /// Place et division prévues (premier seeding), 1-based.
    pub expected_rank: usize,
    pub expected_division: usize,
    /// Place et zone actuelles (Elo), 1-based.
    pub current_rank: usize,
    pub current_division: usize,
    /// Motif de non-éligibilité, affichable tel quel.
    pub ineligible: Option<String>,
    /// Éligibilité forcée par l'admin.
    pub forced: bool,
    /// Matchs visibles contre des équipes du seeding, résultats inattendus d'abord, puis par semaine.
    pub matches: Vec<ComparedMatch>,
}

#[derive(Debug, Clone)]
pub struct ComparedMatch {
    pub match_id: Uuid,
    pub week: i32,
    /// `None` : match sans origine enregistrée (colonne facultative).
    pub origin: Option<MatchOrigin>,
    pub status: MatchStatus,
    /// `season_teams.id` ; ses places sont dans [`SeedingComparison::teams`].
    pub opponent: Uuid,
    pub opponent_name: String,
    /// (équipe, adversaire) ; match validé ou forfait seulement.
    pub score: Option<(i32, i32)>,
    /// Victoire contre une équipe prévue au-dessus, ou défaite contre une équipe prévue en dessous.
    pub unexpected: bool,
}

/// Classement prévu et classement actuel, avec les matchs qui expliquent les écarts. Lecture seule.
/// Les équipes pas encore placées sont dans [`crate::seeding::FirstSeeding::to_place`].
pub async fn seeding_comparison(db: &Db, season_id: Uuid) -> Result<SeedingComparison> {
    let mut conn = db.acquire().await?;
    let standing = current_standing(&mut conn, season_id).await?;
    let names = team_names(&mut conn, season_id).await?;
    let teams = sqlx::query!(
        r#"select st.id, st.preseason_forced, s.preseason_rounds, s.preseason_required, s.preseason_min_matches,
                  (select count(*) from roster_entries re where re.season_team_id = st.id and re.left_at is null) as "size!"
           from season_teams st join seasons s on s.id = st.season_id where st.season_id = $1"#,
        season_id
    )
    .fetch_all(&mut *conn)
    .await?;
    let info: HashMap<Uuid, (i32, Option<MatchOrigin>)> = sqlx::query!(
        r#"select m.id, w.index, m.preseason_origin as "origin: MatchOrigin" from matches m join weeks w on w.id = m.week_id
           join divisions d on d.id = m.division_id where d.season_id = $1 and d.kind = 'preseason'"#,
        season_id
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(|r| (r.id, (r.index, r.origin)))
    .collect();
    let (ids, played) = standing.validated();
    let ineligible = |size: i64, forced: bool, done: i64, min: i64| -> Result<Option<String>> {
        Ok(match eligibility_of(size, done, min, forced)? {
            EligibilityVerdict::Ineligible { label, .. } => Some(label),
            EligibilityVerdict::Eligible { .. } => None,
        })
    };

    let mut out = vec![];
    for r in &standing.ratings {
        let id = r.team_id;
        let unexpected: HashSet<Uuid> = unexpected_results(&standing.seeding, &played, &id)
            .map_err(|e| Error::InvalidSetting(e.to_string()))?
            .into_iter()
            .map(|i| ids[i])
            .collect();
        let mut matches = vec![];
        for m in standing.matches.iter().filter(|m| m.team_a_id == id || m.team_b_id == id) {
            let home = m.team_a_id == id;
            let opponent = if home { m.team_b_id } else { m.team_a_id };
            // Match créé entre les deux lectures : visible à la prochaine.
            let Some(&(week, origin)) = info.get(&m.id) else { continue };
            matches.push(ComparedMatch {
                match_id: m.id,
                week,
                origin,
                status: m.status,
                opponent,
                opponent_name: names.get(&opponent).cloned().unwrap_or_default(),
                score: standing.scores.get(&m.id).map(|s| if home { (s.a, s.b) } else { (s.b, s.a) }),
                unexpected: unexpected.contains(&m.id),
            });
        }
        matches.sort_by_key(|m| (!m.unexpected, m.week));
        let t = teams.iter().find(|t| t.id == id).ok_or(Error::UnknownSeasonTeam(id))?;
        let min = required_matches(t.preseason_rounds.unwrap_or(0), t.preseason_required, t.preseason_min_matches);
        let done = matches.iter().filter(|m| m.score.is_some()).count() as i64;
        out.push(ComparedTeam {
            season_team_id: id,
            team_name: names.get(&id).cloned().unwrap_or_default(),
            elo: r.elo,
            expected_rank: r.seed,
            expected_division: division_at(&standing.division_sizes, r.seed) + 1,
            current_rank: r.rank,
            current_division: division_at(&standing.division_sizes, r.rank) + 1,
            ineligible: ineligible(t.size, t.preseason_forced, done, min)?,
            forced: t.preseason_forced,
            matches,
        });
    }
    let unranked = teams
        .iter()
        .filter(|t| !standing.seeding.contains(&t.id))
        .map(|t| {
            let min = required_matches(t.preseason_rounds.unwrap_or(0), t.preseason_required, t.preseason_min_matches);
            let ineligible = ineligible(t.size, t.preseason_forced, 0, min)?;
            Ok(UnrankedTeam { season_team_id: t.id, ineligible, forced: t.preseason_forced })
        })
        .collect::<Result<_>>()?;
    Ok(SeedingComparison { teams: out, unranked, division_sizes: standing.division_sizes })
}

/// Ouverture de la répartition en divisions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Distribution {
    pub open: bool,
    /// Durée de la pré-saison, donc numéro de sa dernière semaine ; `None` : pas de pré-saison.
    pub last_week: Option<i32>,
    /// Matchs de pré-saison visibles encore à jouer ou à valider.
    pub remaining: i64,
}

pub async fn distribution(db: &Db, season_id: Uuid, now: jiff::Timestamp) -> Result<Distribution> {
    distribution_on(&mut *db.acquire().await?, season_id, now).await
}

/// Ouverte dès que la semaine d'index égal à la durée configurée est publiée, ou finie : jamais publiée, elle ne peut plus
/// l'être. Semaines pas encore créées : même fin que `build_season_weeks`. Allonger la durée la referme. Toujours
/// ouverte sans pré-saison, ou si la saison a commencé sans qu'aucun seeding n'ait été enregistré.
async fn distribution_on(conn: &mut PgConnection, season_id: Uuid, now: jiff::Timestamp) -> Result<Distribution> {
    let r = sqlx::query!(
        r#"select s.preseason_rounds as last_week,
                  (s.preseason_rounds is null or (s.status = 'running' and s.preseason_division_sizes is null)
                   or coalesce((select w.published_at is not null or w.ends_at <= $2
                                from weeks w join divisions d on d.id = w.division_id
                                where d.season_id = s.id and d.kind = 'preseason' and w.index = s.preseason_rounds),
                               (s.preseason_first_monday + 7 * s.preseason_rounds)::timestamp at time zone o.timezone
                               - interval '1 millisecond' <= $2, false)) as "open!",
                  (select count(*) from matches m join divisions d on d.id = m.division_id
                   where d.season_id = s.id and d.kind = 'preseason' and match_visible(m)
                   and m.status not in ('validated', 'forfeit', 'not_played')) as "remaining!"
           from seasons s join organizations o on o.id = s.organization_id where s.id = $1"#,
        season_id,
        ts(now) as Ts
    )
    .fetch_optional(conn)
    .await?
    .ok_or(Error::SeasonNotFound)?;
    Ok(Distribution { open: r.open, last_week: r.last_week, remaining: r.remaining })
}

/// Valide le second seeding (ou l'unique seeding d'une saison sans pré-saison) : la liste `order`, coupée selon
/// `division_sizes`, remplit les divisions de rang 1, 2, 3… Celles qui manquent sont créées (« Division N ») ; les
/// équipes de la saison absentes de `order` repassent « à placer ». Les divisions en trop, vidées, sont conservées et
/// renvoyées dans [`PlacementOutcome::empty_divisions`]. Tout ou rien.
///
/// Limites : répartition ouverte ([`Distribution`]), saison en inscription ou en cours, division sans calendrier, roster minimum de toutes les équipes placées, même inchangées
/// (sauf dans une division au calendrier généré : elles n'en bougent plus). L'éligibilité n'est qu'indicative : l'admin a le dernier mot. Une division ne se
/// crée pas dans une saison en cours. `expected` : voir [`crate::seeding::seeding_version`].
pub async fn validate_second_seeding(
    db: &Db,
    season_id: Uuid,
    order: &[Uuid],
    division_sizes: &[usize],
    expected: Option<&str>,
    now: jiff::Timestamp,
) -> Result<PlacementOutcome> {
    check_split(order, division_sizes)?;
    let mut tx = db.begin().await?;
    lock_season(&mut tx, season_id).await?;
    let season = load_season(&mut tx, season_id).await?;
    if !matches!(season.status, SeasonStatus::Registration | SeasonStatus::Running) {
        return Err(Error::SeasonNotEditable(season.status));
    }
    if !distribution_on(&mut tx, season_id, now).await?.open {
        return Err(Error::PreseasonDistributionClosed);
    }
    let conflict = match check_version(&mut tx, season_id, expected).await {
        Err(e @ Error::SeedingConflict) => Some(e),
        r => r.map(|()| None)?,
    };
    let existing =
        sqlx::query!("select rank, id, name from divisions where season_id = $1 and kind = 'division' order by rank", season_id)
            .fetch_all(&mut *tx)
            .await?;
    let all = sqlx::query_scalar!("select id from season_teams where season_id = $1", season_id).fetch_all(&mut *tx).await?;
    let mut assignments: Vec<(Uuid, Option<Uuid>)> = all.into_iter().filter(|t| !order.contains(t)).map(|t| (t, None)).collect();
    let mut rest = order;
    for (rank, &size) in (1..).zip(division_sizes) {
        let division = match existing.iter().find(|d| d.rank == rank) {
            Some(d) => d.id,
            None => {
                if let Some(e) = conflict {
                    return Err(e);
                }
                ensure_not_started(season.status)?;
                create_division_on(&mut tx, &season, &format!("Division {rank}"), rank).await?.id
            }
        };
        let (teams, others) = rest.split_at(size);
        assignments.extend(teams.iter().map(|t| (*t, Some(division))));
        rest = others;
    }
    let assigned = assign_in_tx(&mut tx, &season, &assignments).await;
    // Double clic : la base contient déjà ces divisions. Sinon la transaction est abandonnée.
    if let Some(e) = conflict
        && !matches!(assigned, Ok((0, 0)))
    {
        return Err(e);
    }
    let (placed, unplaced) = assigned?;
    tx.commit().await?;
    let used = division_sizes.len() as i32;
    let empty_divisions = existing.into_iter().filter(|d| d.rank > used).map(|d| (d.id, d.name)).collect();
    Ok(PlacementOutcome { placed, unplaced, empty_divisions })
}
