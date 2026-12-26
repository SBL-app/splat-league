//! Cycle de vie du score d'un match : saisie, validation adverse, contestation, décisions du staff (SPEC §10).

use jiff::Timestamp;
use splat_core::score::{Score, compute_score, forfeit_score};
use splat_core::time::{SCORE_AUTO_VALIDATION, TOURNAMENT_SCORE_AUTO_VALIDATION};
use splat_core::{Game, Side};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::bot_events::enqueue_bot_event;
use crate::teams::{captain_side, is_captain};
use crate::week_config::{WeekConfig, week_config};
use crate::{Db, DisputeStatus, Error, MapMode, Match, MatchKind, MatchStatus, Result, Ts, match_scores::games_of, ts};

struct Head {
    organization_id: Uuid,
    division_id: Uuid,
    kind: MatchKind,
    playoff_round: Option<i32>,
    playoff_position: Option<i32>,
    forfeit_loser: Option<String>,
    historical_score_a: Option<i32>,
    historical_score_b: Option<i32>,
    week_id: Uuid,
    team_a_id: Uuid,
    team_b_id: Uuid,
    status: MatchStatus,
    reported_by: Option<Uuid>,
    validation_deadline: Option<Ts>,
}

/// Verrouille la ligne du match pour la durée de la transaction. Un match en brouillon est introuvable.
async fn lock_match(conn: &mut PgConnection, match_id: Uuid) -> Result<Head> {
    sqlx::query_as!(
        Head,
        r#"select organization_id, division_id, kind as "kind: _", playoff_round, playoff_position, forfeit_loser,
                  historical_score_a, historical_score_b,
                  week_id, team_a_id, team_b_id, status as "status: _", reported_by, validation_deadline as "validation_deadline: _"
           from matches m where id = $1 and match_visible(m) for update"#,
        match_id
    )
    .fetch_optional(conn)
    .await?
    .ok_or(Error::MatchNotFound)
}

/// Événement `match.result_final` (annonce dans `#résultats`), dans la transaction qui rend le résultat définitif.
/// `corrected` : le match était déjà validé ou forfait, le résultat change.
pub(crate) async fn enqueue_result_final(conn: &mut PgConnection, org: Uuid, match_id: Uuid, corrected: bool) -> Result<()> {
    enqueue_bot_event(conn, org, "match.result_final", &serde_json::json!({ "match_id": match_id, "corrected": corrected }))
        .await?;
    Ok(())
}

/// Passe le match en attente de validation adverse (aussi utilisée par le pick/ban) et enfile `match.score_submitted`
/// (message du score dans le fil, #88), dans la transaction de l'appelant.
pub async fn mark_awaiting_validation(conn: &mut PgConnection, match_id: Uuid, by_user_id: Uuid, now: Timestamp) -> Result<()> {
    let org = sqlx::query_scalar!(
        "update matches m set status = 'awaiting_validation', reported_by = $2,
                validation_deadline = case when s.kind = 'tournament' then $4::timestamptz else $3 end
         from divisions d join seasons s on s.id = d.season_id where m.id = $1 and d.id = m.division_id
         returning m.organization_id",
        match_id,
        by_user_id,
        ts(now + SCORE_AUTO_VALIDATION) as _,
        ts(now + TOURNAMENT_SCORE_AUTO_VALIDATION) as _
    )
    .fetch_one(&mut *conn)
    .await?;
    enqueue_bot_event(conn, org, "match.score_submitted", &serde_json::json!({ "match_id": match_id })).await?;
    Ok(())
}

/// Un capitaine saisit les manches 1..n d'un match en cartes imposées : `(numéro, vainqueur)`.
pub async fn submit_score(db: &Db, match_id: Uuid, by_user_id: Uuid, games: &[(i32, Side)], now: Timestamp) -> Result<()> {
    let mut tx = db.begin().await?;
    let m = lock_match(&mut tx, match_id).await?;
    if captain_side(&mut tx, by_user_id, m.team_a_id, m.team_b_id).await?.is_none() {
        return Err(Error::NotCaptain);
    }
    if !matches!(m.status, MatchStatus::Scheduled | MatchStatus::InProgress) {
        return Err(Error::MatchNotPlayable);
    }
    let map_mode = sqlx::query_scalar!(r#"select map_mode as "map_mode: MapMode" from weeks where id = $1"#, m.week_id)
        .fetch_one(&mut *tx)
        .await?;
    if map_mode == MapMode::Pickban {
        return Err(Error::PickbanMatch);
    }
    let Some(WeekConfig::Imposed { games: imposed }) = week_config(db, m.week_id).await? else {
        return Err(Error::WeekNotConfigured);
    };
    let games: Vec<Game> = games
        .iter()
        .map(|&(number, winner)| {
            let (_, mode, stage) = imposed.iter().find(|g| g.0 == number).ok_or(splat_core::score::ScoreError::NonConsecutive)?;
            Ok(Game { number, mode: *mode, stage: stage.clone(), winner })
        })
        .collect::<Result<_, splat_core::score::ScoreError>>()?;
    compute_score(&games)?;
    replace_games(&mut tx, match_id, m.organization_id, &games).await?;
    mark_awaiting_validation(&mut tx, match_id, by_user_id, now).await?;
    tx.commit().await?;
    Ok(())
}

async fn replace_games(conn: &mut PgConnection, match_id: Uuid, org: Uuid, games: &[Game]) -> Result<()> {
    // La manche 0 (pick/ban) est conservée : seules les manches >= 1 sont remplacées.
    sqlx::query!("delete from games where match_id = $1 and number >= 1", match_id).execute(&mut *conn).await?;
    for g in games {
        sqlx::query!(
            "insert into games (organization_id, match_id, number, mode, stage, winner) values ($1, $2, $3, $4, $5, $6)",
            org,
            match_id,
            g.number,
            g.mode.code(),
            g.stage,
            g.winner.code()
        )
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// Équipe de l'auteur du score parmi `team_a` et `team_b`, même s'il a quitté l'équipe ou perdu le rôle de capitaine depuis.
pub async fn reporter_team(conn: &mut PgConnection, reporter: Uuid, team_a: Uuid, team_b: Uuid) -> Result<Option<Uuid>> {
    Ok(sqlx::query_scalar!(
        "select season_team_id from roster_entries where user_id = $1 and season_team_id in ($2, $3)
         order by joined_at desc limit 1",
        reporter,
        team_a,
        team_b
    )
    .fetch_optional(conn)
    .await?)
}

/// Verrouille le match, exige `awaiting_validation`, une échéance non passée et un capitaine
/// de l'équipe opposée à celle de l'auteur du score.
async fn lock_for_opponent(
    db: &Db,
    match_id: Uuid,
    by_user_id: Uuid,
    now: Timestamp,
) -> Result<(sqlx::Transaction<'static, sqlx::Postgres>, Head)> {
    let mut tx = db.begin().await?;
    let m = lock_match(&mut tx, match_id).await?;
    if m.status != MatchStatus::AwaitingValidation {
        return Err(Error::InvalidTransition("le match n'attend pas de validation".into()));
    }
    if m.validation_deadline.is_some_and(|d| d.to_jiff() <= now) {
        return Err(Error::InvalidTransition("l'échéance de validation est passée".into()));
    }
    let reporter = m.reported_by.ok_or_else(|| Error::InvalidTransition("score sans auteur".into()))?;
    let reporter_team = reporter_team(&mut tx, reporter, m.team_a_id, m.team_b_id).await?;
    let opponent_team = if reporter_team == Some(m.team_a_id) { m.team_b_id } else { m.team_a_id };
    if reporter_team.is_none() || !is_captain(&mut tx, by_user_id, opponent_team).await? {
        return Err(Error::NotOpponentCaptain);
    }
    Ok((tx, m))
}

/// Le capitaine adverse confirme le score.
pub async fn confirm_score(db: &Db, match_id: Uuid, by_user_id: Uuid, now: Timestamp) -> Result<()> {
    let (mut tx, m) = lock_for_opponent(db, match_id, by_user_id, now).await?;
    sqlx::query!("update matches set status = 'validated' where id = $1", match_id).execute(&mut *tx).await?;
    enqueue_result_final(&mut tx, m.organization_id, match_id, false).await?;
    tx.commit().await?;
    Ok(())
}

/// Le capitaine adverse conteste : litige ouvert, décision au staff.
pub async fn contest_score(db: &Db, match_id: Uuid, by_user_id: Uuid, reason: &str, now: Timestamp) -> Result<()> {
    let reason = reason.trim();
    if reason.is_empty() {
        return Err(Error::EmptyReason);
    }
    let (mut tx, m) = lock_for_opponent(db, match_id, by_user_id, now).await?;
    sqlx::query!("update matches set status = 'disputed' where id = $1", match_id).execute(&mut *tx).await?;
    let dispute_id = sqlx::query_scalar!(
        "insert into disputes (organization_id, match_id, opened_by, reason) values ($1, $2, $3, $4) returning id",
        m.organization_id,
        match_id,
        by_user_id,
        reason
    )
    .fetch_one(&mut *tx)
    .await?;
    let payload = serde_json::json!({ "match_id": match_id, "dispute_id": dispute_id });
    enqueue_bot_event(&mut tx, m.organization_id, "dispute.opened", &payload).await?;
    tx.commit().await?;
    Ok(())
}

/// Valide les scores dont l'échéance est passée ; renvoie les matchs validés. Idempotent.
/// L'annonce est enfilée ici, dans la même transaction (pas par la tâche appelante).
pub async fn auto_validate_scores(db: &Db, now: Timestamp) -> Result<Vec<Uuid>> {
    let mut tx = db.begin().await?;
    let done = sqlx::query!(
        "update matches set status = 'validated'
         where status = 'awaiting_validation' and validation_deadline <= $1 and match_visible(matches) returning id, organization_id",
        ts(now) as _
    )
    .fetch_all(&mut *tx)
    .await?;
    for m in &done {
        enqueue_result_final(&mut tx, m.organization_id, m.id, false).await?;
    }
    tx.commit().await?;
    Ok(done.into_iter().map(|m| m.id).collect())
}

/// Résultat posé par le staff.
#[derive(Debug, Clone)]
pub enum Outcome {
    Games(Vec<Game>),
    /// Équipe perdante par forfait.
    Forfeit(Side),
}

pub(crate) async fn close_dispute(
    conn: &mut PgConnection,
    match_id: Uuid,
    staff_user_id: Uuid,
    resolution: Option<&str>,
) -> Result<()> {
    sqlx::query!(
        "update disputes set status = 'resolved', resolved_by = $2, resolution = $3 where match_id = $1 and status = 'open'",
        match_id,
        staff_user_id,
        resolution
    )
    .execute(conn)
    .await?;
    Ok(())
}

fn other(s: Side) -> Side {
    if s == Side::A { Side::B } else { Side::A }
}

/// Vainqueur actuel du match d'après son état enregistré (`None` : pas encore de résultat).
async fn current_winner(conn: &mut PgConnection, match_id: Uuid, m: &Head) -> Result<Option<Side>> {
    if let Some(loser) = m.forfeit_loser.as_deref().and_then(Side::parse) {
        return Ok(Some(other(loser)));
    }
    if let (Some(a), Some(b)) = (m.historical_score_a, m.historical_score_b) {
        return Ok(Some(if a > b { Side::A } else { Side::B }));
    }
    let games = games_of(conn, &[match_id]).await?.remove(&match_id).unwrap_or_default();
    Ok(compute_score(&games).ok().map(|s| s.winner))
}

/// Playoffs : verrouille la division du match (rien pour un autre type de match), avant le match, dans l'ordre
/// d'`advance_playoffs` (division seule). Le comptage de [`guard_next_playoff_round`] voit alors le tour suivant
/// créé par un avancement concurrent. `no key update` : n'attend pas les insertions qui référencent la division.
async fn lock_playoff_division(conn: &mut PgConnection, match_id: Uuid) -> Result<()> {
    sqlx::query_scalar!(
        "select d.id from divisions d join matches m on m.division_id = d.id
         where m.id = $1 and m.kind = 'playoff' for no key update of d",
        match_id
    )
    .fetch_optional(conn)
    .await?;
    Ok(())
}

/// Playoffs : une fois créé un match qui dépend de celui-ci, dans l'un ou l'autre tableau, son vainqueur ne change plus.
async fn guard_next_playoff_round(conn: &mut PgConnection, match_id: Uuid, m: &Head, new_winner: Side) -> Result<()> {
    let (MatchKind::Playoff, Some(round), Some(position)) = (m.kind, m.playoff_round, m.playoff_position) else {
        return Ok(());
    };
    if current_winner(conn, match_id, m).await? != Some(new_winner)
        && crate::playoffs::has_next_match(conn, m.division_id, round, position).await?
    {
        return Err(Error::InvalidTransition(
            "le match du tour suivant des playoffs existe déjà : le vainqueur ne peut plus changer".into(),
        ));
    }
    Ok(())
}

/// Sélection staff des parties importées (`import::select_battles_by_staff`) : verrouille le match et, si la sélection
/// décide le match (`new` : manches gagnées A, B), refuse d'inverser le vainqueur d'un tour de playoffs déjà suivi,
/// comme [`staff_set_result`], et refuse d'ouvrir un litige (`unregistered` : joueur non inscrit) sur un forfait ou un
/// score historique, que le statut `disputed` effacerait. Renvoie `corrected` : un forfait est remplacé, ou le score
/// d'un match validé change.
pub(crate) async fn guard_staff_selection(
    conn: &mut PgConnection,
    match_id: Uuid,
    new: Option<(i32, i32)>,
    unregistered: bool,
) -> Result<bool> {
    lock_playoff_division(conn, match_id).await?;
    let m = lock_match(conn, match_id).await?;
    let Some((a, b)) = new else { return Ok(false) };
    let kept =
        if m.status == MatchStatus::Forfeit { Some("le forfait") } else { m.historical_score_a.map(|_| "le score historique") };
    if let (true, Some(kept)) = (unregistered, kept) {
        return Err(Error::InvalidTransition(format!(
            "la sélection contient un joueur non inscrit : elle ouvrirait un litige et effacerait {kept} du match ; \
             corrige le résultat depuis la fiche du match"
        )));
    }
    guard_next_playoff_round(conn, match_id, &m, if a > b { Side::A } else { Side::B }).await?;
    Ok(match m.status {
        MatchStatus::Forfeit => true,
        MatchStatus::Validated => {
            let previous = match (m.historical_score_a, m.historical_score_b) {
                (Some(a), Some(b)) => Some((a, b)),
                _ => {
                    let games = games_of(conn, &[match_id]).await?.remove(&match_id).unwrap_or_default();
                    compute_score(&games).ok().map(|s| (s.a, s.b))
                }
            };
            previous != Some((a, b))
        }
        _ => false,
    })
}

/// Le staff fixe le résultat (saisie, litige, correction d'un match déjà validé ou forfait).
pub async fn staff_set_result(
    db: &Db,
    match_id: Uuid,
    staff_user_id: Uuid,
    outcome: Outcome,
    resolution: Option<&str>,
    _now: Timestamp,
) -> Result<()> {
    let mut tx = db.begin().await?;
    lock_playoff_division(&mut tx, match_id).await?;
    let m = lock_match(&mut tx, match_id).await?;
    if m.status == MatchStatus::Unscheduled {
        return Err(Error::InvalidTransition("match non planifié".into()));
    }
    let resolution = resolution.map(str::trim).filter(|r| !r.is_empty());
    if m.status == MatchStatus::Disputed && resolution.is_none() {
        return Err(Error::EmptyReason);
    }
    let new_winner = match &outcome {
        Outcome::Games(games) => compute_score(games)?.winner,
        Outcome::Forfeit(loser) => other(*loser),
    };
    guard_next_playoff_round(&mut tx, match_id, &m, new_winner).await?;
    match &outcome {
        Outcome::Games(games) => {
            replace_games(&mut tx, match_id, m.organization_id, games).await?;
            sqlx::query!(
                "update matches set status = 'validated', forfeit_loser = null, validation_deadline = null,
                 historical_score_a = null, historical_score_b = null where id = $1",
                match_id
            )
            .execute(&mut *tx)
            .await?;
        }
        Outcome::Forfeit(loser) => {
            sqlx::query!("delete from games where match_id = $1 and number >= 1", match_id).execute(&mut *tx).await?;
            sqlx::query!(
                "update matches set status = 'forfeit', forfeit_loser = $2, validation_deadline = null,
                 historical_score_a = null, historical_score_b = null where id = $1",
                match_id,
                loser.code()
            )
            .execute(&mut *tx)
            .await?;
        }
    }
    close_dispute(&mut tx, match_id, staff_user_id, resolution).await?;
    let corrected = matches!(m.status, MatchStatus::Validated | MatchStatus::Forfeit);
    enqueue_result_final(&mut tx, m.organization_id, match_id, corrected).await?;
    tx.commit().await?;
    Ok(())
}

/// Litige rejeté : le score soumis est validé tel quel.
pub async fn resolve_dispute_keep_score(db: &Db, match_id: Uuid, staff_user_id: Uuid, resolution: &str) -> Result<()> {
    let resolution = resolution.trim();
    if resolution.is_empty() {
        return Err(Error::EmptyReason);
    }
    let mut tx = db.begin().await?;
    let m = lock_match(&mut tx, match_id).await?;
    if m.status != MatchStatus::Disputed {
        return Err(Error::InvalidTransition("le match n'est pas contesté".into()));
    }
    sqlx::query!("update matches set status = 'validated' where id = $1", match_id).execute(&mut *tx).await?;
    close_dispute(&mut tx, match_id, staff_user_id, Some(resolution)).await?;
    enqueue_result_final(&mut tx, m.organization_id, match_id, false).await?;
    tx.commit().await?;
    Ok(())
}

#[derive(Debug, Clone)]
pub struct DisputeRow {
    pub id: Uuid,
    pub match_id: Uuid,
    pub opened_by: Option<Uuid>,
    pub reason: String,
    pub status: DisputeStatus,
    pub resolved_by: Option<Uuid>,
    pub resolution: Option<String>,
}

#[derive(Debug, Clone)]
pub struct MatchResult {
    pub status: MatchStatus,
    pub score: Option<Score>,
    pub games: Vec<Game>,
    pub reported_by: Option<Uuid>,
    pub validation_deadline: Option<Timestamp>,
    /// Litige le plus récent.
    pub dispute: Option<DisputeRow>,
}

pub async fn match_result(db: &Db, match_id: Uuid) -> Result<MatchResult> {
    let mut conn = db.acquire().await?;
    let m = sqlx::query!(
        r#"select status as "status: MatchStatus", reported_by, validation_deadline as "deadline: Ts", forfeit_loser
           from matches where id = $1"#,
        match_id
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(Error::MatchNotFound)?;
    let mut games = games_of(&mut conn, &[match_id]).await?.remove(&match_id).unwrap_or_default();
    games.sort_by_key(|g| g.number);
    let score = match m.forfeit_loser.as_deref().and_then(Side::parse) {
        Some(loser) => Some(forfeit_score(loser)),
        None => compute_score(&games).ok(),
    };
    let dispute = sqlx::query_as!(
        DisputeRow,
        r#"select id, match_id, opened_by, reason, status as "status: _", resolved_by, resolution
           from disputes where match_id = $1 order by created_at desc, id limit 1"#,
        match_id
    )
    .fetch_optional(&mut *conn)
    .await?;
    Ok(MatchResult {
        status: m.status,
        score,
        games,
        reported_by: m.reported_by,
        validation_deadline: m.deadline.map(|t| t.to_jiff()),
        dispute,
    })
}

/// Litiges ouverts de l'organisation (optionnellement d'une division).
pub async fn open_disputes(db: &Db, organization_id: Uuid, division_id: Option<Uuid>) -> Result<Vec<DisputeRow>> {
    Ok(sqlx::query_as!(
        DisputeRow,
        r#"select d.id, d.match_id, d.opened_by, d.reason, d.status as "status: _", d.resolved_by, d.resolution
           from disputes d join matches m on m.id = d.match_id
           where d.organization_id = $1 and d.status = 'open' and ($2::uuid is null or m.division_id = $2)
           order by d.created_at, d.id"#,
        organization_id,
        division_id
    )
    .fetch_all(db)
    .await?)
}

/// Matchs en attente d'une décision du staff.
pub async fn matches_awaiting_staff(db: &Db, organization_id: Uuid, division_id: Option<Uuid>) -> Result<Vec<Match>> {
    Ok(sqlx::query_as!(
        Match,
        r#"select id, organization_id, division_id, week_id, team_a_id, team_b_id,
                  kind as "kind: _", status as "status: _", scheduled_at as "scheduled_at: _",
                  forfeit_loser, playoff_round, playoff_position, historical_score_a, historical_score_b
           from matches
           where organization_id = $1 and status = 'staff_decision' and ($2::uuid is null or division_id = $2)
           order by created_at, id"#,
        organization_id,
        division_id
    )
    .fetch_all(db)
    .await?)
}
