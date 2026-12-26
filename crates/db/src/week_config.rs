//! Configuration des semaines : modes des manches, cartes imposées ou pick/ban (SPEC §9).

use std::collections::HashSet;

use splat_core::splatoon::{STAGES, is_stage_id};
use splat_core::{Mode, StageId};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::{Db, DivisionKind, Error, MapMode, Result, Ts, Week, WeekKind};

/// Liste de cartes d'un mode en pick/ban ; `stages: None` = toutes les cartes du jeu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WeekPool {
    pub mode: Mode,
    pub stages: Option<Vec<StageId>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WeekConfig {
    /// Manches 1..7 : (numéro, mode, carte).
    Imposed {
        games: Vec<(i32, Mode, StageId)>,
    },
    Pickban {
        game0_stage: StageId,
        bans_per_turn: i32,
        games: Vec<(i32, Mode)>,
        pools: Vec<WeekPool>,
    },
}

impl WeekConfig {
    fn numbers_and_modes(&self) -> Vec<(i32, Mode)> {
        match self {
            WeekConfig::Imposed { games } => games.iter().map(|g| (g.0, g.1)).collect(),
            WeekConfig::Pickban { games, .. } => games.clone(),
        }
    }
}

/// Liste effective des cartes d'un mode en pick/ban (toutes les cartes si `stages` absent).
pub fn stages_for_mode(config: &WeekConfig, mode: Mode) -> Vec<StageId> {
    let WeekConfig::Pickban { pools, .. } = config else { return vec![] };
    match pools.iter().find(|p| p.mode == mode) {
        None => vec![],
        Some(WeekPool { stages: Some(s), .. }) => s.clone(),
        Some(WeekPool { stages: None, .. }) => STAGES.iter().map(|s| s.id.to_string()).collect(),
    }
}

fn invalid(reason: impl Into<String>) -> Error {
    Error::InvalidWeekConfig(reason.into())
}

fn check_stage(s: &str) -> Result<()> {
    if is_stage_id(s) { Ok(()) } else { Err(invalid(format!("carte inconnue « {s} »"))) }
}

pub fn validate_week_config(config: &WeekConfig) -> Result<()> {
    let mut numbers: Vec<i32> = config.numbers_and_modes().iter().map(|g| g.0).collect();
    numbers.sort();
    if numbers != (1..=7).collect::<Vec<_>>() {
        return Err(invalid("exactement 7 manches numérotées de 1 à 7"));
    }
    match config {
        WeekConfig::Imposed { games } => games.iter().try_for_each(|g| check_stage(&g.2)),
        WeekConfig::Pickban { game0_stage, bans_per_turn, games, pools } => {
            check_stage(game0_stage)?;
            if !(0..=3).contains(bans_per_turn) {
                return Err(invalid(format!("bans par tour entre 0 et 3, reçu {bans_per_turn}")));
            }
            let mut seen = HashSet::new();
            for p in pools {
                if !seen.insert(p.mode) {
                    return Err(invalid(format!("liste en double pour le mode {}", p.mode)));
                }
                if let Some(stages) = &p.stages {
                    if stages.is_empty() {
                        return Err(invalid(format!("liste vide pour le mode {}", p.mode)));
                    }
                    stages.iter().try_for_each(|s| check_stage(s))?;
                    // Cartes connues et sans doublon : 25 au plus, ce qu'exige le menu du bot (valeurs uniques, 25 options).
                    let mut unique = HashSet::new();
                    if let Some(s) = stages.iter().find(|s| !unique.insert(*s)) {
                        return Err(invalid(format!("carte en double pour le mode {} : {s}", p.mode)));
                    }
                }
            }
            match games.iter().find(|g| !seen.contains(&g.1)) {
                Some(g) => Err(invalid(format!("aucune liste pour le mode {} (manche {})", g.1, g.0))),
                None => Ok(()),
            }
        }
    }
}

struct GameRow {
    week_id: Uuid,
    number: i32,
    mode: String,
    stage: Option<String>,
}

struct PoolRow {
    week_id: Uuid,
    mode: String,
    all_stages: bool,
    stages: Vec<String>,
}

fn build_config(week: &Week, games: &[&GameRow], pools: &[&PoolRow]) -> Option<WeekConfig> {
    if games.len() != 7 {
        return None;
    }
    let mut games: Vec<&&GameRow> = games.iter().collect();
    games.sort_by_key(|g| g.number);
    match week.map_mode {
        MapMode::Imposed => Some(WeekConfig::Imposed {
            games: games.iter().map(|g| Some((g.number, Mode::parse(&g.mode)?, g.stage.clone()?))).collect::<Option<_>>()?,
        }),
        MapMode::Pickban => {
            let mut pools: Vec<WeekPool> = pools
                .iter()
                .map(|p| Some(WeekPool { mode: Mode::parse(&p.mode)?, stages: (!p.all_stages).then(|| p.stages.clone()) }))
                .collect::<Option<_>>()?;
            pools.sort_by_key(|p| p.mode);
            Some(WeekConfig::Pickban {
                game0_stage: week.game0_stage.clone()?,
                bans_per_turn: week.bans_per_turn,
                games: games.iter().map(|g| Some((g.number, Mode::parse(&g.mode)?))).collect::<Option<_>>()?,
                pools,
            })
        }
    }
}

pub(crate) async fn load_week(conn: &mut PgConnection, week_id: Uuid) -> Result<Option<Week>> {
    Ok(sqlx::query_as!(
        Week,
        r#"select id, organization_id, division_id, index, starts_at as "starts_at: _", ends_at as "ends_at: _",
                  kind as "kind: _", map_mode as "map_mode: _", game0_mode, game0_stage, bans_per_turn
           from weeks where id = $1"#,
        week_id
    )
    .fetch_optional(conn)
    .await?)
}

async fn games_and_pools(conn: &mut PgConnection, week_ids: &[Uuid]) -> Result<(Vec<GameRow>, Vec<PoolRow>)> {
    let games = sqlx::query_as!(GameRow, "select week_id, number, mode, stage from week_games where week_id = any($1)", week_ids)
        .fetch_all(&mut *conn)
        .await?;
    let pools =
        sqlx::query_as!(PoolRow, "select week_id, mode, all_stages, stages from week_pools where week_id = any($1)", week_ids)
            .fetch_all(&mut *conn)
            .await?;
    Ok((games, pools))
}

fn config_of(week: &Week, games: &[GameRow], pools: &[PoolRow]) -> Option<WeekConfig> {
    let g: Vec<&GameRow> = games.iter().filter(|g| g.week_id == week.id).collect();
    let p: Vec<&PoolRow> = pools.iter().filter(|p| p.week_id == week.id).collect();
    build_config(week, &g, &p)
}

/// `None` tant que les 7 manches ne sont pas configurées (ou semaine inconnue).
pub async fn week_config(db: &Db, week_id: Uuid) -> Result<Option<WeekConfig>> {
    week_config_on(&mut *db.acquire().await?, week_id).await
}

/// Variante de [`week_config`] sur une connexion donnée (typiquement celle d'une transaction en cours).
pub(crate) async fn week_config_on(conn: &mut PgConnection, week_id: Uuid) -> Result<Option<WeekConfig>> {
    let Some(week) = load_week(conn, week_id).await? else { return Ok(None) };
    let (games, pools) = games_and_pools(conn, &[week_id]).await?;
    Ok(config_of(&week, &games, &pools))
}

async fn write_week(conn: &mut PgConnection, week: &Week, config: &WeekConfig) -> Result<()> {
    if week.kind == WeekKind::Preseason && matches!(config, WeekConfig::Pickban { .. }) {
        return Err(Error::PreseasonPickban);
    }
    let locked = sqlx::query_scalar!(
        "select exists (select 1 from matches where week_id = $1
           and status in ('in_progress', 'awaiting_validation', 'validated', 'disputed', 'staff_decision', 'forfeit'))",
        week.id
    )
    .fetch_one(&mut *conn)
    .await?;
    if locked == Some(true) {
        return Err(Error::WeekLocked);
    }
    let (map_mode, game0_mode, game0_stage, bans) = match config {
        WeekConfig::Imposed { .. } => (MapMode::Imposed, None, None, 1),
        WeekConfig::Pickban { game0_stage, bans_per_turn, .. } => {
            (MapMode::Pickban, Some(Mode::TW.code()), Some(game0_stage.as_str()), *bans_per_turn)
        }
    };
    sqlx::query!(
        "update weeks set map_mode = $2, game0_mode = $3, game0_stage = $4, bans_per_turn = $5 where id = $1",
        week.id,
        map_mode as _,
        game0_mode,
        game0_stage,
        bans
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!("delete from week_games where week_id = $1", week.id).execute(&mut *conn).await?;
    sqlx::query!("delete from week_pools where week_id = $1", week.id).execute(&mut *conn).await?;
    let games: Vec<(i32, Mode, Option<&str>)> = match config {
        WeekConfig::Imposed { games } => games.iter().map(|g| (g.0, g.1, Some(g.2.as_str()))).collect(),
        WeekConfig::Pickban { games, .. } => games.iter().map(|g| (g.0, g.1, None)).collect(),
    };
    for (number, mode, stage) in games {
        sqlx::query!(
            "insert into week_games (organization_id, week_id, number, mode, stage) values ($1, $2, $3, $4, $5)",
            week.organization_id,
            week.id,
            number,
            mode.code(),
            stage
        )
        .execute(&mut *conn)
        .await?;
    }
    if let WeekConfig::Pickban { pools, .. } = config {
        for p in pools {
            sqlx::query!(
                "insert into week_pools (organization_id, week_id, mode, all_stages, stages) values ($1, $2, $3, $4, $5)",
                week.organization_id,
                week.id,
                p.mode.code(),
                p.stages.is_none(),
                p.stages.as_deref().unwrap_or(&[])
            )
            .execute(&mut *conn)
            .await?;
        }
    }
    Ok(())
}

/// Une semaine créée en cours de saison reprend la configuration de la semaine de même numéro d'une autre division, si elle
/// existe : les cartes d'une semaine sont communes à la saison, et l'écran ne peut plus les enregistrer une fois qu'un de
/// ses matchs a commencé.
pub(crate) async fn copy_sibling_config(conn: &mut PgConnection, week_id: Uuid) -> Result<()> {
    let Some(week) = load_week(&mut *conn, week_id).await? else { return Ok(()) };
    let siblings = sqlx::query_scalar!(
        "select w.id from weeks w join divisions d on d.id = w.division_id
         where w.index = $2 and w.id <> $1 and d.kind = 'division'
           and d.season_id = (select season_id from divisions where id = $3) order by d.rank",
        week_id,
        week.index,
        week.division_id
    )
    .fetch_all(&mut *conn)
    .await?;
    for s in siblings {
        if let Some(config) = week_config_on(&mut *conn, s).await? {
            return write_week(conn, &week, &config).await;
        }
    }
    Ok(())
}

/// Modes proposés pour les manches 1 à 7.
pub const DEFAULT_MODES: [Mode; 7] = [Mode::SZ, Mode::TC, Mode::RM, Mode::CB, Mode::SZ, Mode::TC, Mode::RM];

/// Toutes les cartes du jeu, dans un ordre tiré au hasard.
pub fn shuffled_stages() -> Vec<&'static str> {
    let mut ids: Vec<&str> = STAGES.iter().map(|s| s.id).collect();
    // Mélange par clés aléatoires (UUID v4) : pas de dépendance.
    ids.sort_by_cached_key(|_| Uuid::new_v4());
    ids
}

/// Configuration jouable telle quelle, avec les modes par défaut : cartes imposées tirées au hasard, sans doublon, ou pick/ban
/// parmi toutes les cartes du jeu, avec un ban par tour et une carte de manche 0 tirée au hasard.
pub(crate) async fn draw_week_config(conn: &mut PgConnection, week_id: Uuid, pickban: bool) -> Result<()> {
    let week = load_week(&mut *conn, week_id).await?.ok_or(Error::WeekNotFound)?;
    if pickban {
        let config = WeekConfig::Pickban {
            game0_stage: shuffled_stages()[0].to_string(),
            bans_per_turn: 1,
            games: (1..).zip(DEFAULT_MODES).collect(),
            pools: Mode::ALL
                .into_iter()
                .filter(|m| DEFAULT_MODES.contains(m))
                .map(|mode| WeekPool { mode, stages: None })
                .collect(),
        };
        return write_week(conn, &week, &config).await;
    }
    let games = (1..).zip(DEFAULT_MODES).zip(shuffled_stages()).map(|((n, mode), stage)| (n, mode, stage.to_string()));
    write_week(conn, &week, &WeekConfig::Imposed { games: games.collect() }).await
}

/// Remplace la configuration d'une semaine (une transaction).
pub async fn set_week_config(db: &Db, week_id: Uuid, config: &WeekConfig) -> Result<()> {
    validate_week_config(config)?;
    let mut tx = db.begin().await?;
    let week = load_week(&mut tx, week_id).await?.ok_or(Error::WeekNotFound)?;
    write_week(&mut tx, &week, config).await?;
    tx.commit().await?;
    Ok(())
}

/// `kind` : semaines des divisions, ou celles de la pré-saison.
async fn season_weeks(conn: &mut PgConnection, season_id: Uuid, kind: DivisionKind, index: Option<i32>) -> Result<Vec<Week>> {
    Ok(sqlx::query_as!(
        Week,
        r#"select w.id, w.organization_id, w.division_id, w.index, w.starts_at as "starts_at: _", w.ends_at as "ends_at: _",
                  w.kind as "kind: _", w.map_mode as "map_mode: _", w.game0_mode, w.game0_stage, w.bans_per_turn
           from weeks w join divisions d on d.id = w.division_id
           where d.season_id = $1 and d.kind = $3 and ($2::int is null or w.index = $2) order by w.index, d.rank"#,
        season_id,
        index,
        kind as DivisionKind
    )
    .fetch_all(conn)
    .await?)
}

/// Même configuration pour la semaine `week_index` de toutes les divisions de la saison (ou de la pré-saison). Renvoie le nombre de semaines
/// modifiées ; tout ou rien.
pub async fn set_season_week_config(
    db: &Db,
    season_id: Uuid,
    kind: DivisionKind,
    week_index: i32,
    config: &WeekConfig,
) -> Result<usize> {
    validate_week_config(config)?;
    let mut tx = db.begin().await?;
    let weeks = season_weeks(&mut tx, season_id, kind, Some(week_index)).await?;
    for w in &weeks {
        write_week(&mut tx, w, config).await?;
    }
    tx.commit().await?;
    Ok(weeks.len())
}

/// Vrai si un match de la semaine `week_index` d'une division de la saison a dépassé l'état « planifié » :
/// `set_season_week_config` refuserait alors avec `Error::WeekLocked`.
pub async fn season_week_locked(db: &Db, season_id: Uuid, kind: DivisionKind, week_index: i32) -> Result<bool> {
    Ok(sqlx::query_scalar!(
        r#"select exists (select 1 from matches m join weeks w on w.id = m.week_id join divisions d on d.id = w.division_id
           where d.season_id = $1 and d.kind = $3 and w.index = $2
           and m.status in ('in_progress', 'awaiting_validation', 'validated', 'disputed', 'staff_decision', 'forfeit')) as "locked!""#,
        season_id,
        week_index,
        kind as DivisionKind
    )
    .fetch_one(db)
    .await?)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WeekConfigState {
    Configured,
    Partial,
    Missing,
}

#[derive(Debug, Clone)]
pub struct SeasonWeekConfigStatus {
    pub index: i32,
    pub starts_at: Ts,
    pub ends_at: Ts,
    pub kind: WeekKind,
    pub state: WeekConfigState,
    /// Configuration de la première division, pour préremplir le formulaire.
    pub config: Option<WeekConfig>,
}

/// État de configuration de chaque semaine de la saison, toutes divisions confondues (ou de la pré-saison).
pub async fn season_weeks_config_status(db: &Db, season_id: Uuid, kind: DivisionKind) -> Result<Vec<SeasonWeekConfigStatus>> {
    let mut conn = db.acquire().await?;
    let weeks = season_weeks(&mut conn, season_id, kind, None).await?;
    let ids: Vec<Uuid> = weeks.iter().map(|w| w.id).collect();
    let (games, pools) = games_and_pools(&mut conn, &ids).await?;
    let mut out: Vec<(SeasonWeekConfigStatus, usize, usize)> = vec![];
    for w in &weeks {
        let cfg = config_of(w, &games, &pools);
        let ok = cfg.is_some() as usize;
        match out.last_mut() {
            Some((s, total, oks)) if s.index == w.index => {
                *total += 1;
                *oks += ok;
            }
            _ => out.push((
                SeasonWeekConfigStatus {
                    index: w.index,
                    starts_at: w.starts_at,
                    ends_at: w.ends_at,
                    kind: w.kind,
                    state: WeekConfigState::Missing,
                    config: cfg,
                },
                1,
                ok,
            )),
        }
    }
    Ok(out
        .into_iter()
        .map(|(mut s, total, ok)| {
            s.state = if ok == total {
                WeekConfigState::Configured
            } else if ok == 0 {
                WeekConfigState::Missing
            } else {
                WeekConfigState::Partial
            };
            s
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn imposed() -> WeekConfig {
        WeekConfig::Imposed { games: (1..=7).map(|n| (n, Mode::SZ, STAGES[n as usize].id.to_string())).collect() }
    }
    fn pickban() -> WeekConfig {
        WeekConfig::Pickban {
            game0_stage: STAGES[0].id.into(),
            bans_per_turn: 1,
            games: (1..=7).map(|n| (n, if n % 2 == 0 { Mode::RM } else { Mode::SZ })).collect(),
            pools: vec![
                WeekPool { mode: Mode::SZ, stages: None },
                WeekPool { mode: Mode::RM, stages: Some(vec![STAGES[1].id.into(), STAGES[2].id.into()]) },
            ],
        }
    }

    #[test]
    fn validation() {
        assert!(validate_week_config(&imposed()).is_ok());
        assert!(validate_week_config(&pickban()).is_ok());
        let WeekConfig::Imposed { games } = imposed() else { unreachable!() };
        assert!(validate_week_config(&WeekConfig::Imposed { games: games[1..].to_vec() }).is_err());
        let same = games.iter().map(|g| (1, g.1, g.2.clone())).collect();
        assert!(validate_week_config(&WeekConfig::Imposed { games: same }).is_err());
        let bad_stage = games.iter().map(|g| (g.0, g.1, "nope".into())).collect();
        assert!(validate_week_config(&WeekConfig::Imposed { games: bad_stage }).is_err());

        let WeekConfig::Pickban { games, pools, .. } = pickban() else { unreachable!() };
        let pb = |game0: &str, bans: i32, pools: Vec<WeekPool>| WeekConfig::Pickban {
            game0_stage: game0.into(),
            bans_per_turn: bans,
            games: games.clone(),
            pools,
        };
        assert!(validate_week_config(&pb("nope", 1, pools.clone())).is_err());
        assert!(validate_week_config(&pb(STAGES[0].id, 4, pools.clone())).is_err());
        assert!(validate_week_config(&pb(STAGES[0].id, -1, pools.clone())).is_err());
        assert!(validate_week_config(&pb(STAGES[0].id, 1, vec![WeekPool { mode: Mode::SZ, stages: None }])).is_err());
        let dup = vec![pools[0].clone(), pools[0].clone(), pools[1].clone()];
        assert!(validate_week_config(&pb(STAGES[0].id, 1, dup)).is_err());
        let empty = vec![pools[0].clone(), WeekPool { mode: Mode::RM, stages: Some(vec![]) }];
        assert!(validate_week_config(&pb(STAGES[0].id, 1, empty)).is_err());
        let unknown = vec![pools[0].clone(), WeekPool { mode: Mode::RM, stages: Some(vec!["nope".into()]) }];
        assert!(validate_week_config(&pb(STAGES[0].id, 1, unknown)).is_err());
        let twice = vec![pools[0].clone(), WeekPool { mode: Mode::RM, stages: Some(vec![STAGES[1].id.into(); 2]) }];
        assert!(validate_week_config(&pb(STAGES[0].id, 1, twice)).is_err());
    }

    #[test]
    fn cartes_d_un_mode() {
        assert_eq!(stages_for_mode(&pickban(), Mode::SZ).len(), STAGES.len());
        assert_eq!(stages_for_mode(&pickban(), Mode::RM).len(), 2);
        assert!(stages_for_mode(&pickban(), Mode::CB).is_empty());
        assert!(stages_for_mode(&imposed(), Mode::SZ).is_empty());
    }
}
