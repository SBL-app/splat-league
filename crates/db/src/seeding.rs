//! Premier seeding et classement actuel (Elo) de la pré-saison (SPEC §16, ADR 0004).
//!
//! Contrat : réservé au rôle admin, contrôlé par l'appelant. Rien de ce module n'est public : ni seeding, ni Elo.
//! Toute écriture prend d'abord le verrou de la ligne de la saison, comme [`crate::preseason`].

use std::collections::{HashMap, HashSet};

use splat_core::preseason::rating::{TeamRating, compute_ratings};
use splat_core::standings::PlayedMatch;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::match_scores::{division_matches, scores};
use crate::preseason::{PreviousPlacement, container_id, lock_season, previous_placements};
use crate::{Db, Error, Match, MatchKind, MatchStatus, Result, SeasonStatus, SqlDate, Ts};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeedingTeam {
    pub season_team_id: Uuid,
    pub team_name: String,
    pub roster_size: i64,
    /// Saison précédente de la ligue ; `None` pour une nouvelle équipe.
    pub previous: Option<PreviousPlacement>,
    /// Ajoutée une fois le seeding figé.
    pub late: bool,
    /// A un match de pré-saison visible, proposé et publié ou libre.
    pub has_match: bool,
}

impl SeedingTeam {
    /// Place encore modifiable par [`insert_late_team`].
    pub fn movable(&self) -> bool {
        self.late && !self.has_match
    }
}

#[derive(Debug, Clone)]
pub struct FirstSeeding {
    /// Équipes placées, la mieux classée d'abord.
    pub order: Vec<SeedingTeam>,
    /// Effectifs des divisions provisoires (index 0 = D1) ; leur somme est `order.len()`.
    pub division_sizes: Vec<usize>,
    /// Équipes à placer à la main, par ordre alphabétique.
    pub to_place: Vec<SeedingTeam>,
    /// `false` : rien d'enregistré, `order` est le préremplissage d'après la saison précédente.
    pub saved: bool,
    /// Première publication : le seeding ne change plus, sauf [`insert_late_team`].
    pub frozen_at: Option<Ts>,
}

/// Premier seeding enregistré, ou à défaut son préremplissage (division puis rang de la saison précédente).
pub async fn first_seeding(db: &Db, season_id: Uuid) -> Result<FirstSeeding> {
    let mut conn = db.acquire().await?;
    let s = sqlx::query!(
        r#"select league_id, first_monday as "first_monday: SqlDate", preseason_division_sizes as sizes,
                  preseason_seeding_frozen_at as "frozen_at: Ts"
           from seasons where id = $1"#,
        season_id
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(Error::SeasonNotFound)?;
    let previous = previous_placements(&mut conn, s.league_id, s.first_monday).await?;
    let rows = sqlx::query!(
        r#"select st.id, st.team_id, st.preseason_seed, st.preseason_late, t.name,
                  exists (select 1 from matches m where st.id in (m.team_a_id, m.team_b_id) and m.kind = 'preseason'
                          and match_visible(m)) as "has_match!",
                  (select count(*) from roster_entries re where re.season_team_id = st.id and re.left_at is null) as "size!"
           from season_teams st join teams t on t.id = st.team_id where st.season_id = $1 order by lower(t.name), st.id"#,
        season_id
    )
    .fetch_all(&mut *conn)
    .await?;
    let saved = s.sizes.is_some();
    let (mut order, mut to_place) = (vec![], vec![]);
    for r in rows {
        let previous = previous.get(&r.team_id).cloned();
        let place = if saved { r.preseason_seed.map(|p| (0, p)) } else { previous.as_ref().map(|p| (p.division_rank, p.rank)) };
        let team = SeedingTeam {
            season_team_id: r.id,
            team_name: r.name,
            roster_size: r.size,
            previous,
            late: r.preseason_late,
            has_match: r.has_match,
        };
        match place {
            Some(p) => order.push((p, team)),
            None => to_place.push(team),
        }
    }
    order.sort_by_key(|(p, _)| *p);
    let division_sizes = match s.sizes {
        Some(sizes) => to_usize(sizes),
        None => order.chunk_by(|a, b| a.0.0 == b.0.0).map(<[_]>::len).collect(),
    };
    Ok(FirstSeeding {
        order: order.into_iter().map(|(_, t)| t).collect(),
        division_sizes,
        to_place,
        saved,
        frozen_at: s.frozen_at,
    })
}

fn to_usize(sizes: Vec<i32>) -> Vec<usize> {
    // CHECK `seasons_preseason_division_sizes` : tous positifs.
    sizes.into_iter().map(|n| n as usize).collect()
}

/// Empreinte du seeding et du placement enregistrés (places, effectifs, divisions). À lire **avant** les données à
/// modifier, puis à rendre à l'écriture : une modification faite entre-temps y est refusée ([`Error::SeedingConflict`]).
pub async fn seeding_version(db: &Db, season_id: Uuid) -> Result<String> {
    version(&mut *db.acquire().await?, season_id).await
}

async fn version(conn: &mut PgConnection, season_id: Uuid) -> Result<String> {
    // Une équipe ni classée ni placée n'y figure pas : une inscription ne gêne pas l'admin en train de classer.
    sqlx::query_scalar!(
        r#"select md5(concat_ws('|', coalesce(s.preseason_division_sizes::text, '-'),
                  (select string_agg(concat_ws(':', st.id, coalesce(st.preseason_seed, 0), st.division_id), ',' order by st.id)
                   from season_teams st
                   where st.season_id = s.id and (st.preseason_seed is not null or st.division_id is not null)),
                  (select string_agg(concat_ws(':', d.id, d.rank), ',' order by d.id)
                   from divisions d where d.season_id = s.id and d.kind = 'division'))) as "version!"
           from seasons s where s.id = $1"#,
        season_id
    )
    .fetch_optional(conn)
    .await?
    .ok_or(Error::SeasonNotFound)
}

/// À appeler saison verrouillée. `None` : pas de contrôle.
pub(crate) async fn check_version(conn: &mut PgConnection, season_id: Uuid, expected: Option<&str>) -> Result<()> {
    match expected {
        Some(v) if version(conn, season_id).await? != v => Err(Error::SeedingConflict),
        _ => Ok(()),
    }
}

/// Liste ordonnée coupée en divisions : chaque équipe une fois, aucune division vide, somme des effectifs exacte.
pub fn check_split(order: &[Uuid], division_sizes: &[usize]) -> Result<()> {
    let invalid = |m: &str| Err(Error::InvalidSetting(m.into()));
    if order.iter().collect::<HashSet<_>>().len() != order.len() {
        return invalid("une équipe figure deux fois dans le seeding");
    }
    if division_sizes.is_empty() || division_sizes.contains(&0) {
        return invalid("chaque division doit compter au moins une équipe");
    }
    if division_sizes.iter().try_fold(0usize, |sum, n| sum.checked_add(*n)) != Some(order.len()) {
        return invalid("les effectifs des divisions ne correspondent pas au nombre d'équipes placées");
    }
    Ok(())
}

pub(crate) fn ensure_not_started(status: SeasonStatus) -> Result<()> {
    match status {
        SeasonStatus::Draft | SeasonStatus::Registration => Ok(()),
        s => Err(Error::SeasonNotEditable(s)),
    }
}

/// Remplace le premier seeding. `order` : équipes placées, la meilleure d'abord ; les autres restent « à placer ».
/// Refusé une fois figé. `expected` : voir [`seeding_version`].
pub async fn save_first_seeding(
    db: &Db,
    season_id: Uuid,
    order: &[Uuid],
    division_sizes: &[usize],
    expected: Option<&str>,
) -> Result<()> {
    check_split(order, division_sizes)?;
    let mut tx = db.begin().await?;
    let s = lock_season(&mut tx, season_id).await?;
    ensure_not_started(s.status)?;
    if s.rounds.is_none() {
        return Err(Error::PreseasonNotEnabled);
    }
    if frozen(&mut tx, season_id).await? {
        return Err(Error::PreseasonSeedingFrozen);
    }
    let sizes: Vec<i32> = division_sizes.iter().map(|n| *n as i32).collect();
    let checked = check_version(&mut tx, season_id, expected).await;
    if matches!(checked, Err(Error::SeedingConflict)) {
        // Double clic : la base contient déjà cette liste.
        let saved = sqlx::query!(
            r#"select preseason_division_sizes as sizes,
                      array(select st.id from season_teams st where st.season_id = s.id and st.preseason_seed is not null
                            order by st.preseason_seed) as "order!: Vec<Uuid>"
               from seasons s where s.id = $1"#,
            season_id
        )
        .fetch_one(&mut *tx)
        .await?;
        return if saved.sizes.as_ref() == Some(&sizes) && saved.order == order { Ok(()) } else { checked };
    }
    checked?;
    let known: HashSet<Uuid> = sqlx::query_scalar!("select id from season_teams where season_id = $1", season_id)
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .collect();
    if let Some(id) = order.iter().find(|id| !known.contains(id)) {
        return Err(Error::UnknownSeasonTeam(*id));
    }
    // Une seule instruction : l'unicité des places n'est vérifiée qu'à la fin.
    sqlx::query!(
        "update season_teams set preseason_seed = array_position($2::uuid[], id) where season_id = $1",
        season_id,
        order
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!("update seasons set preseason_division_sizes = $2 where id = $1", season_id, &sizes).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

async fn frozen(conn: &mut PgConnection, season_id: Uuid) -> Result<bool> {
    Ok(sqlx::query_scalar!(
        r#"select (preseason_seeding_frozen_at is not null) as "frozen!" from seasons where id = $1"#,
        season_id
    )
    .fetch_one(conn)
    .await?)
}

/// Insère une équipe encore « à placer » dans le seeding enregistré, même figé : place `position` (1-based) de la
/// division provisoire `division` (1 = D1), dont l'effectif augmente d'une équipe. Elle joue dès le brouillon suivant.
/// Une équipe insérée après le gel se déplace de la même façon jusqu'à la publication de son premier match ; `position`
/// se compte alors sans elle. `expected` : voir [`seeding_version`].
pub async fn insert_late_team(
    db: &Db,
    season_id: Uuid,
    season_team_id: Uuid,
    division: usize,
    position: usize,
    expected: Option<&str>,
) -> Result<()> {
    let mut tx = db.begin().await?;
    ensure_not_started(lock_season(&mut tx, season_id).await?.status)?;
    let conflict = check_version(&mut tx, season_id, expected).await;
    let mut sizes = division_sizes(&mut tx, season_id).await?;
    let above: usize = sizes.iter().take(division.saturating_sub(1)).sum();
    let team = sqlx::query!(
        r#"select st.preseason_seed as seed,
                  st.preseason_late and not exists (select 1 from matches m where st.id in (m.team_a_id, m.team_b_id)
                                                    and m.kind = 'preseason' and match_visible(m)) as "movable!"
           from season_teams st where st.id = $1 and st.season_id = $2"#,
        season_team_id,
        season_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(Error::UnknownSeasonTeam(season_team_id))?;
    // Double clic : l'équipe est déjà à cette place.
    let size = division.checked_sub(1).and_then(|d| sizes.get(d)).copied().unwrap_or(0);
    if matches!(conflict, Err(Error::SeedingConflict))
        && (1..=size).contains(&position)
        && team.seed == Some((above + position) as i32)
    {
        return Ok(());
    }
    conflict?;
    if let Some(seed) = team.seed {
        if !team.movable {
            return Err(Error::InvalidSetting(
                "cette équipe est déjà dans le premier seeding, sa place ne peut plus être modifiée".into(),
            ));
        }
        let from = division_at(&sizes, seed as usize);
        sizes[from] -= 1;
    }
    let above: usize = sizes.iter().take(division.saturating_sub(1)).sum();
    match division.checked_sub(1).and_then(|d| sizes.get_mut(d)) {
        Some(size) if (1..=*size + 1).contains(&position) => *size += 1,
        _ => return Err(Error::InvalidSetting("place hors du premier seeding".into())),
    }
    let mut order = sqlx::query_scalar!(
        "select id from season_teams where season_id = $1 and preseason_seed is not null order by preseason_seed",
        season_id
    )
    .fetch_all(&mut *tx)
    .await?;
    order.retain(|t| *t != season_team_id);
    order.insert(above + position - 1, season_team_id);
    check_split(&order, &sizes)?;
    let late = frozen(&mut tx, season_id).await?;
    // Une seule instruction : l'unicité des places n'est vérifiée qu'à la fin.
    sqlx::query!(
        "update season_teams set preseason_seed = array_position($2::uuid[], id), preseason_late = preseason_late or (id = $3 and $4)
         where season_id = $1",
        season_id,
        &order,
        season_team_id,
        late
    )
    .execute(&mut *tx)
    .await?;
    let sizes: Vec<i32> = sizes.into_iter().map(|n| n as i32).collect();
    sqlx::query!("update seasons set preseason_division_sizes = $2 where id = $1", season_id, &sizes).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

async fn division_sizes(conn: &mut PgConnection, season_id: Uuid) -> Result<Vec<usize>> {
    sqlx::query_scalar!("select preseason_division_sizes from seasons where id = $1", season_id)
        .fetch_optional(conn)
        .await?
        .ok_or(Error::SeasonNotFound)?
        .map(to_usize)
        .ok_or(Error::PreseasonSeedingMissing)
}

/// Noms des équipes de la saison, par inscription.
pub(crate) async fn team_names(conn: &mut PgConnection, season_id: Uuid) -> Result<HashMap<Uuid, String>> {
    let rows = sqlx::query!(
        "select st.id, t.name from season_teams st join teams t on t.id = st.team_id where st.season_id = $1",
        season_id
    )
    .fetch_all(conn)
    .await?;
    Ok(rows.into_iter().map(|r| (r.id, r.name)).collect())
}

/// Classement actuel, recalculé à chaque lecture depuis les scores validés.
pub(crate) struct Standing {
    pub ratings: Vec<TeamRating<Uuid>>,
    pub division_sizes: Vec<usize>,
    /// Matchs visibles entre équipes du seeding, dans l'ordre de `scores`.
    pub matches: Vec<Match>,
    pub scores: HashMap<Uuid, splat_core::score::Score>,
    /// Premier seeding.
    pub seeding: Vec<Uuid>,
}

/// Division (index 0 = D1) de la place `place` (1-based).
pub(crate) fn division_at(division_sizes: &[usize], place: usize) -> usize {
    let mut end = 0;
    division_sizes.iter().take_while(|n| (end += **n, end < place).1).count()
}

impl Standing {
    /// Place actuelle (1-based) et zone (index 0 = D1) d'une équipe du seeding.
    pub fn zone(&self, team: Uuid) -> Result<(usize, usize)> {
        let r = self.ratings.iter().find(|r| r.team_id == team).ok_or(Error::UnknownSeasonTeam(team))?;
        Ok((r.rank, division_at(&self.division_sizes, r.rank)))
    }

    /// Matchs au score validé, seuls comptés par l'Elo (forfaits exclus), avec leur match d'origine.
    pub fn validated(&self) -> (Vec<Uuid>, Vec<PlayedMatch<Uuid>>) {
        self.matches
            .iter()
            .filter(|m| m.status == MatchStatus::Validated)
            .map(|m| {
                let s = &self.scores[&m.id];
                let kind = m.kind.to_core();
                (m.id, PlayedMatch { kind, team_a: m.team_a_id, team_b: m.team_b_id, score_a: s.a, score_b: s.b })
            })
            .unzip()
    }
}

pub(crate) async fn current_standing(conn: &mut PgConnection, season_id: Uuid) -> Result<Standing> {
    let division_sizes = division_sizes(conn, season_id).await?;
    let seeding = sqlx::query_scalar!(
        "select id from season_teams where season_id = $1 and preseason_seed is not null order by preseason_seed",
        season_id
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut matches = match container_id(conn, season_id).await? {
        Some(c) => division_matches(conn, c).await?,
        None => vec![],
    };
    // Une équipe inscrite en cours peut jouer un match libre avant d'être placée : il comptera ensuite.
    matches.retain(|m| m.kind == MatchKind::Preseason && seeding.contains(&m.team_a_id) && seeding.contains(&m.team_b_id));
    let scores = scores(conn, &matches).await?;
    let mut standing = Standing { ratings: vec![], division_sizes, matches, scores, seeding };
    standing.ratings = compute_ratings(&standing.seeding, &standing.division_sizes, &standing.validated().1)
        .map_err(|e| Error::InvalidSetting(e.to_string()))?;
    Ok(standing)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn division_d_une_place() {
        let places: Vec<usize> = (1..=6).map(|p| division_at(&[2, 1, 3], p)).collect();
        assert_eq!(places, [0, 0, 1, 2, 2, 2]);
    }
}
