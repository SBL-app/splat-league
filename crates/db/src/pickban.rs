//! Pick/ban persisté (SPEC §9) : chaque étape est stockée (`games` pour un résultat, `pickban_actions` pour un ban ou
//! un pick) et l'état se reconstruit en rejouant `splat_core::pickban` depuis le début. Le bot conduit le déroulé et
//! le reprend après un redémarrage avec `matches_with_pickban_in_progress` puis `pickban_state`.

use jiff::{SignedDuration, Timestamp};
use splat_core::pickban::{self, Action, Phase, PickBanConfig, PickBanError, PickBanState};
use splat_core::{Mode, Side};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::scores::mark_awaiting_validation;
use crate::teams::captain_side;
use crate::week_config::{WeekConfig, stages_for_mode, week_config_on};
use crate::{Db, Error, MatchStatus, PickbanKind, Result, Ts, ts};

struct Head {
    organization_id: Uuid,
    week_id: Uuid,
    team_a_id: Uuid,
    team_b_id: Uuid,
    status: MatchStatus,
    pickban_timeout_sec: i32,
}

/// Verrouille la ligne du match pour la durée de la transaction : deux étapes simultanées sont sérialisées.
async fn lock_match(conn: &mut PgConnection, match_id: Uuid) -> Result<Head> {
    sqlx::query_as!(
        Head,
        r#"select m.organization_id, m.week_id, m.team_a_id, m.team_b_id, m.status as "status: _", o.pickban_timeout_sec
           from matches m join organizations o on o.id = m.organization_id where m.id = $1 and match_visible(m) for update of m"#,
        match_id
    )
    .fetch_optional(conn)
    .await?
    .ok_or(Error::MatchNotFound)
}

async fn config_for_week(conn: &mut PgConnection, week_id: Uuid) -> Result<PickBanConfig> {
    let config = week_config_on(conn, week_id).await?.ok_or(Error::NotPickbanMatch)?;
    let WeekConfig::Pickban { game0_stage, bans_per_turn, games, .. } = &config else { return Err(Error::NotPickbanMatch) };
    // `games` est trié par numéro de manche (1..7).
    let modes: Vec<Mode> = games.iter().map(|g| g.1).collect();
    Ok(PickBanConfig {
        game0_stage: game0_stage.clone(),
        game0_mode: Mode::TW,
        pools: modes.iter().map(|&m| (m, stages_for_mode(&config, m))).collect(),
        modes,
        bans_per_turn: *bans_per_turn as u32,
    })
}

/// Configuration du pick/ban d'après la semaine actuelle du match.
pub async fn pickban_config_for_match(db: &Db, match_id: Uuid) -> Result<PickBanConfig> {
    config_for_match(&mut *db.acquire().await?, match_id).await
}

async fn config_for_match(conn: &mut PgConnection, match_id: Uuid) -> Result<PickBanConfig> {
    let week_id = sqlx::query_scalar!("select week_id from matches where id = $1", match_id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or(Error::MatchNotFound)?;
    config_for_week(conn, week_id).await
}

struct GameRow {
    number: i32,
    winner: String,
    created_at: Ts,
}

struct ActionRow {
    game_number: i32,
    kind: PickbanKind,
    side: String,
    stage: Option<String>,
    at: Ts,
}

fn side(code: &str) -> Side {
    Side::parse(code).expect("côté A ou B garanti par une contrainte CHECK")
}

/// Rejoue les étapes stockées dans l'ordre du déroulé : pour chaque manche, bans, pick puis résultat.
/// Un ban expiré (carte nulle) se rejoue comme `Action::Timeout` ; un pick expiré comme le pick de la carte stockée.
async fn replay(conn: &mut PgConnection, match_id: Uuid, config: PickBanConfig) -> Result<(PickBanState, Option<Timestamp>)> {
    let games = sqlx::query_as!(
        GameRow,
        r#"select number, winner, created_at as "created_at: _" from games where match_id = $1"#,
        match_id
    )
    .fetch_all(&mut *conn)
    .await?;
    let actions = sqlx::query_as!(
        ActionRow,
        r#"select game_number, kind as "kind: _", side, stage, at as "at: _"
           from pickban_actions where match_id = $1 order by at, created_at"#,
        match_id
    )
    .fetch_all(&mut *conn)
    .await?;

    let mut steps: Vec<((i32, u8), Action, Timestamp)> = vec![];
    for g in games {
        steps.push(((g.number, 2), Action::Result { winner: side(&g.winner) }, g.created_at.to_jiff()));
    }
    for a in actions {
        let by = side(&a.side);
        let order = if a.kind == PickbanKind::Ban { 0 } else { 1 };
        let action = match (a.kind, a.stage) {
            (PickbanKind::Ban, None) => Action::Timeout,
            (PickbanKind::Ban, Some(stage)) => Action::Ban { by, stage },
            (PickbanKind::Pick, Some(stage)) => Action::Pick { by, stage },
            (PickbanKind::Pick, None) => return Err(PickBanError::StageUnavailable.into()),
        };
        steps.push(((a.game_number, order), action, a.at.to_jiff()));
    }
    steps.sort_by_key(|s| s.0);

    let mut state = pickban::start(config).map_err(|e| Error::InvalidWeekConfig(e.to_string()))?;
    let mut last = None;
    for (_, action, at) in steps {
        // Le hasard n'est jamais rejoué : seul un ban expiré redevient un `Timeout`, qui ne tire rien.
        if action == Action::Timeout && !matches!(state.phase, Phase::Ban { .. }) {
            return Err(PickBanError::WrongPhase.into());
        }
        state = pickban::apply(&state, action, || 0.0)?;
        last = last.max(Some(at));
    }
    Ok((state, last))
}

/// État rejoué du pick/ban et instant de la dernière étape (`None` : aucune étape).
pub async fn pickban_state(db: &Db, match_id: Uuid) -> Result<(PickBanState, Option<Timestamp>)> {
    let mut conn = db.acquire().await?;
    let config = config_for_match(&mut conn, match_id).await?;
    replay(&mut conn, match_id, config).await
}

/// Un capitaine d'une des deux équipes lance le pick/ban d'un match planifié. Le déroulé repart de zéro : un match
/// passé en rattrapage en plein pick/ban garde ses étapes en base, qui ne valent pas pour sa nouvelle semaine.
pub async fn start_pickban_match(db: &Db, match_id: Uuid, by_user_id: Uuid, _now: Timestamp) -> Result<()> {
    let mut tx = db.begin().await?;
    let m = lock_match(&mut tx, match_id).await?;
    if captain_side(&mut tx, by_user_id, m.team_a_id, m.team_b_id).await?.is_none() {
        return Err(Error::NotCaptain);
    }
    config_for_week(&mut tx, m.week_id).await?;
    // L'import peut faire passer le match « en cours » avant que le pick/ban soit lancé.
    let never_started =
        sqlx::query_scalar!(r#"select discord_pickban_message_id is null as "x!" from matches where id = $1"#, match_id)
            .fetch_one(&mut *tx)
            .await?;
    if m.status != MatchStatus::Scheduled && !(m.status == MatchStatus::InProgress && never_started) {
        return Err(Error::InvalidTransition("seul un match planifié peut commencer son pick/ban".into()));
    }
    // Match pas encore lancé : aucun score validé, les manches stockées sont celles d'un déroulé abandonné.
    sqlx::query!("delete from pickban_actions where match_id = $1", match_id).execute(&mut *tx).await?;
    sqlx::query!("delete from games where match_id = $1", match_id).execute(&mut *tx).await?;
    // Le message de déroulé d'un déroulé abandonné ne vaut plus : '' = lancé, message à poster.
    sqlx::query!("update matches set status = 'in_progress', discord_pickban_message_id = '' where id = $1", match_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn insert_action(
    conn: &mut PgConnection,
    m: &Head,
    match_id: Uuid,
    game: i32,
    kind: PickbanKind,
    by: Side,
    stage: Option<&str>,
    timed_out: bool,
    now: Timestamp,
) -> Result<()> {
    sqlx::query!(
        "insert into pickban_actions (organization_id, match_id, game_number, kind, side, stage, timed_out, at)
         values ($1, $2, $3, $4, $5, $6, $7, $8)",
        m.organization_id,
        match_id,
        game,
        kind as _,
        by.code(),
        stage,
        timed_out,
        ts(now) as _
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Un capitaine enregistre une étape : résultat d'une manche (n'importe quel capitaine des deux équipes, SPEC §9.6),
/// ban ou pick (capitaine du côté `by`). Quand le match est gagné, il passe en attente de validation adverse.
/// Renvoie le nouvel état.
pub async fn record_pickban_step(
    db: &Db,
    match_id: Uuid,
    by_user_id: Uuid,
    action: Action,
    now: Timestamp,
) -> Result<PickBanState> {
    let mut tx = db.begin().await?;
    let m = lock_match(&mut tx, match_id).await?;
    if m.status != MatchStatus::InProgress {
        return Err(Error::InvalidTransition("le pick/ban de ce match n'est pas en cours".into()));
    }
    let captain = captain_side(&mut tx, by_user_id, m.team_a_id, m.team_b_id).await?.ok_or(Error::NotCaptain)?;
    match &action {
        Action::Ban { by, .. } | Action::Pick { by, .. } if *by != captain => return Err(PickBanError::WrongSide.into()),
        Action::Timeout => return Err(Error::InvalidTransition("un délai dépassé passe par apply_pickban_timeout".into())),
        _ => {}
    }
    let config = config_for_week(&mut tx, m.week_id).await?;
    let (state, _) = replay(&mut tx, match_id, config).await?;
    let next = pickban::apply(&state, action.clone(), || 0.0)?;
    match (&action, &state.phase) {
        (Action::Result { .. }, _) => {
            let g = next.games.last().expect("un résultat ajoute une manche");
            sqlx::query!(
                "insert into games (organization_id, match_id, number, mode, stage, winner, created_at)
                 values ($1, $2, $3, $4, $5, $6, $7)",
                m.organization_id,
                match_id,
                g.number,
                g.mode.code(),
                g.stage,
                g.winner.code(),
                ts(now) as _
            )
            .execute(&mut *tx)
            .await?;
        }
        (Action::Ban { by, stage }, Phase::Ban { game, .. }) => {
            insert_action(&mut tx, &m, match_id, *game, PickbanKind::Ban, *by, Some(stage), false, now).await?
        }
        (Action::Pick { by, stage }, Phase::Pick { game, .. }) => {
            insert_action(&mut tx, &m, match_id, *game, PickbanKind::Pick, *by, Some(stage), false, now).await?
        }
        _ => unreachable!("pickban::apply a validé la phase"),
    }
    if matches!(next.phase, Phase::Done { .. }) {
        mark_awaiting_validation(&mut tx, match_id, by_user_id, now).await?;
    }
    tx.commit().await?;
    Ok(next)
}

/// Délai dépassé sur la phase `expected` (manche, ban ou pick) : pas de ban, ou carte tirée par `rng` (dans [0, 1)).
/// N'agit que si la phase courante est encore `expected` et que le délai de l'organisation est écoulé depuis la
/// dernière étape ; sinon `None`. Renvoie le nouvel état.
pub async fn apply_pickban_timeout(
    db: &Db,
    match_id: Uuid,
    expected: (i32, PickbanKind),
    now: Timestamp,
    rng: impl FnOnce() -> f64,
) -> Result<Option<PickBanState>> {
    let mut tx = db.begin().await?;
    let m = lock_match(&mut tx, match_id).await?;
    if m.status != MatchStatus::InProgress {
        return Ok(None);
    }
    let config = config_for_week(&mut tx, m.week_id).await?;
    let (state, last) = replay(&mut tx, match_id, config).await?;
    let (game, kind, by) = match state.phase {
        Phase::Ban { game, by, .. } => (game, PickbanKind::Ban, by),
        Phase::Pick { game, by } => (game, PickbanKind::Pick, by),
        _ => return Ok(None),
    };
    let timeout = SignedDuration::from_secs(m.pickban_timeout_sec.into());
    if (game, kind) != expected || !last.is_some_and(|l| now.duration_since(l) >= timeout) {
        return Ok(None);
    }
    let next = pickban::apply(&state, Action::Timeout, rng)?;
    let stage = match &next.phase {
        Phase::AwaitingResult { stage, .. } if kind == PickbanKind::Pick => Some(stage.as_str()),
        _ => None,
    };
    insert_action(&mut tx, &m, match_id, game, kind, by, stage, true, now).await?;
    tx.commit().await?;
    Ok(Some(next))
}

/// Matchs de l'organisation dont le pick/ban est en cours (reprise après redémarrage du bot).
pub async fn matches_with_pickban_in_progress(db: &Db, organization_id: Uuid) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar!(
        "select m.id from matches m join weeks w on w.id = m.week_id
         where m.organization_id = $1 and m.status = 'in_progress' and w.map_mode = 'pickban'
         order by m.created_at, m.id",
        organization_id
    )
    .fetch_all(db)
    .await?)
}

/// Matchs en pick/ban en cours, toutes organisations : minuterie des délais du bot.
pub async fn all_matches_with_pickban_in_progress(db: &Db) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar!(
        "select m.id from matches m join weeks w on w.id = m.week_id
         where m.status = 'in_progress' and w.map_mode = 'pickban' order by m.created_at, m.id"
    )
    .fetch_all(db)
    .await?)
}

/// Délai par action (secondes) de l'organisation du match.
pub async fn pickban_timeout_sec(db: &Db, match_id: Uuid) -> Result<i32> {
    sqlx::query_scalar!(
        "select o.pickban_timeout_sec from matches m join organizations o on o.id = m.organization_id where m.id = $1",
        match_id
    )
    .fetch_optional(db)
    .await?
    .ok_or(Error::MatchNotFound)
}

/// Message de déroulé du pick/ban dans le fil : `None` sans lancement par le bot (rien à poster), `Some("")` lancé
/// mais aucun message retenu (à poster), sinon son identifiant.
pub async fn pickban_message_id(db: &Db, match_id: Uuid) -> Result<Option<String>> {
    Ok(sqlx::query_scalar!("select discord_pickban_message_id from matches where id = $1", match_id)
        .fetch_optional(db)
        .await?
        .flatten())
}

/// Retient `message_id` comme message de déroulé s'il n'y en a pas encore ; `false` si un autre l'a été entre-temps.
pub async fn claim_pickban_message(db: &Db, match_id: Uuid, message_id: &str) -> Result<bool> {
    let r = sqlx::query!(
        "update matches set discord_pickban_message_id = $2 where id = $1 and discord_pickban_message_id = ''",
        match_id,
        message_id
    )
    .execute(db)
    .await?;
    Ok(r.rows_affected() == 1)
}

/// Le message de déroulé `message_id` n'existe plus : à reposter (sans effet s'il a déjà été remplacé).
pub async fn forget_pickban_message(db: &Db, match_id: Uuid, message_id: &str) -> Result<()> {
    sqlx::query!(
        "update matches set discord_pickban_message_id = '' where id = $1 and discord_pickban_message_id = $2",
        match_id,
        message_id
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Marque l'aide du pick/ban comme montrée ; `true` la première fois seulement.
pub async fn mark_pickban_help_shown(db: &Db, user_id: Uuid, now: Timestamp) -> Result<bool> {
    let r = sqlx::query!(
        "update users set pickban_help_shown_at = $2 where id = $1 and pickban_help_shown_at is null",
        user_id,
        ts(now) as _
    )
    .execute(db)
    .await?;
    Ok(r.rows_affected() == 1)
}
