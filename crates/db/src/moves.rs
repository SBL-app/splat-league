//! Mouvements de joueurs en saison : ajouts, transferts, départs, validation staff (SPEC §5).
//!
//! Toutes les fonctions refusent hors phase `in_season` (`Error::NotInSeason`) : avant la semaine 1, les ajouts sont
//! libres (`teams.rs`). Les règles (quotas, division, minimum) viennent de `splat_core::roster`.
//!
//! Contrat d'autorisation : comme `admin.rs`, le contrôle du rôle staff (`decide_move`, `pending_moves`) est fait par
//! l'appelant (site : `require_role`, bot : rôles du membre) ; le service historise `staff_user_id` dans `decided_by`.
//! Le capitaine est contrôlé ici (`assert_captain`), car le site et le bot appellent tous les deux.

use jiff::Timestamp;
use splat_core::roster::{
    ADD_QUOTA, JoinClass, LeaveBy, MoveKind, PlayerSeasonCtx, RosterPhase, SeasonTeamCtx, TRANSFER_QUOTA, classify_join,
    classify_leave,
};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::bot_events::enqueue_bot_event;
use crate::nintendo::enqueue_teams_without_link;
use crate::teams::{assert_captain, season_roster_phase};
use crate::{Db, Error, Result, RosterMoveKind, RosterMoveStatus, Ts, ts};

#[derive(Debug, Clone)]
pub struct MoveInfo {
    pub id: Uuid,
    pub kind: RosterMoveKind,
    pub status: RosterMoveStatus,
    pub consumes_quota: bool,
    pub user_id: Uuid,
    pub discord_username: String,
    pub from_season_team_id: Option<Uuid>,
    pub from_team: Option<String>,
    pub from_division: Option<String>,
    pub to_season_team_id: Option<Uuid>,
    pub to_team: Option<String>,
    pub to_division: Option<String>,
    pub created_at: Ts,
}

#[derive(Debug, Clone)]
pub struct TeamMoves {
    pub moves: Vec<MoveInfo>,
    pub adds_used: i64,
    pub transfers_in_used: i64,
    pub adds_left: i64,
    pub transfers_left: i64,
}

/// (saison, organisation) d'une équipe de saison.
async fn season_of(conn: &mut PgConnection, season_team_id: Uuid) -> Result<(Uuid, Uuid)> {
    let r = sqlx::query!("select season_id, organization_id from season_teams where id = $1", season_team_id)
        .fetch_optional(conn)
        .await?
        .ok_or(Error::TeamNotFound)?;
    Ok((r.season_id, r.organization_id))
}

async fn assert_in_season(conn: &mut PgConnection, season_id: Uuid, now: Timestamp) -> Result<()> {
    match season_roster_phase(conn, season_id, now).await? {
        Some(RosterPhase::InSeason) => Ok(()),
        _ => Err(Error::NotInSeason),
    }
}

async fn roster_size(conn: &mut PgConnection, season_team_id: Uuid) -> Result<i64> {
    Ok(sqlx::query_scalar!(
        r#"select count(*) as "n!" from roster_entries where season_team_id = $1 and left_at is null"#,
        season_team_id
    )
    .fetch_one(conn)
    .await?)
}

async fn team_ctx(conn: &mut PgConnection, season_team_id: Uuid) -> Result<SeasonTeamCtx<Uuid>> {
    let rank = sqlx::query_scalar!(
        "select d.rank from season_teams st join divisions d on d.id = st.division_id where st.id = $1",
        season_team_id
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(Error::DivisionNotFound)?;
    let used = sqlx::query!(
        r#"select count(*) filter (where kind = 'add') as "adds!", count(*) filter (where kind = 'transfer') as "transfers!"
           from roster_moves where to_season_team_id = $1 and status = 'approved' and consumes_quota"#,
        season_team_id
    )
    .fetch_one(&mut *conn)
    .await?;
    Ok(SeasonTeamCtx {
        season_team_id,
        division_rank: rank,
        roster_size: roster_size(conn, season_team_id).await?,
        adds_used: used.adds,
        transfers_in_used: used.transfers,
    })
}

/// Dernière équipe du joueur dans la saison : active (`Active`) ou quittée (`Left`).
async fn player_ctx(conn: &mut PgConnection, season_id: Uuid, user_id: Uuid) -> Result<PlayerSeasonCtx<Uuid>> {
    let last = sqlx::query!(
        r#"select re.season_team_id, re.left_at is null as "active!", d.rank as "rank?"
           from roster_entries re join season_teams st on st.id = re.season_team_id
           left join divisions d on d.id = st.division_id
           where re.season_id = $1 and re.user_id = $2 order by re.joined_at desc limit 1"#,
        season_id,
        user_id
    )
    .fetch_optional(&mut *conn)
    .await?;
    let Some(l) = last else { return Ok(PlayerSeasonCtx::None) };
    let division_rank = l.rank.ok_or(Error::DivisionNotFound)?;
    Ok(if l.active {
        let roster_size = roster_size(conn, l.season_team_id).await?;
        PlayerSeasonCtx::Active { season_team_id: l.season_team_id, division_rank, roster_size }
    } else {
        PlayerSeasonCtx::Left { last_season_team_id: l.season_team_id, division_rank }
    })
}

fn from_team(p: &PlayerSeasonCtx<Uuid>) -> Option<Uuid> {
    match p {
        PlayerSeasonCtx::None => None,
        PlayerSeasonCtx::Active { season_team_id, .. } => Some(*season_team_id),
        PlayerSeasonCtx::Left { last_season_team_id, .. } => Some(*last_season_team_id),
    }
}

/// Verrouille le joueur (sérialise les demandes concurrentes) et refuse un second mouvement en attente.
async fn assert_no_pending(conn: &mut PgConnection, season_id: Uuid, user_id: Uuid) -> Result<()> {
    sqlx::query!("select id from users where id = $1 for update", user_id).fetch_optional(&mut *conn).await?;
    let pending = sqlx::query_scalar!(
        "select exists (select 1 from roster_moves where season_id = $1 and user_id = $2
                        and status in ('pending_player', 'pending_staff'))",
        season_id,
        user_id
    )
    .fetch_one(conn)
    .await?;
    if pending == Some(true) { Err(Error::MovePending) } else { Ok(()) }
}

/// Demande d'ajout ou de transfert vers l'équipe cible, par un de ses capitaines ; le joueur doit encore accepter.
pub async fn request_join(db: &Db, to_season_team_id: Uuid, user_id: Uuid, by_user_id: Uuid, now: Timestamp) -> Result<Uuid> {
    let mut tx = db.begin().await?;
    let (season_id, org) = season_of(&mut tx, to_season_team_id).await?;
    assert_in_season(&mut tx, season_id, now).await?;
    assert_captain(&mut tx, by_user_id, to_season_team_id).await?;
    let named = sqlx::query_scalar!(
        "select exists (select 1 from in_game_names where user_id = $1 and valid_from <= $2)",
        user_id,
        ts(now) as _
    )
    .fetch_one(&mut *tx)
    .await?;
    if named != Some(true) {
        return Err(Error::MissingInGameName);
    }
    assert_no_pending(&mut tx, season_id, user_id).await?;
    let player = player_ctx(&mut tx, season_id, user_id).await?;
    let target = team_ctx(&mut tx, to_season_team_id).await?;
    let class = classify_join(&player, &target, RosterPhase::InSeason, false).map_err(Error::RosterRule)?;
    let kind = if class.kind == MoveKind::Add { RosterMoveKind::Add } else { RosterMoveKind::Transfer };
    let id = sqlx::query_scalar!(
        "insert into roster_moves (organization_id, season_id, kind, user_id, from_season_team_id, to_season_team_id, consumes_quota)
         values ($1, $2, $3, $4, $5, $6, $7) returning id",
        org,
        season_id,
        kind as _,
        user_id,
        from_team(&player),
        to_season_team_id,
        class.consumes_quota
    )
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(id)
}

struct MoveRow {
    organization_id: Uuid,
    season_id: Uuid,
    kind: RosterMoveKind,
    status: RosterMoveStatus,
    user_id: Uuid,
    from: Option<Uuid>,
    to: Option<Uuid>,
}

async fn lock_move(conn: &mut PgConnection, move_id: Uuid) -> Result<MoveRow> {
    sqlx::query_as!(
        MoveRow,
        r#"select organization_id, season_id, kind as "kind: _", status as "status: _", user_id,
                  from_season_team_id as "from", to_season_team_id as "to"
           from roster_moves where id = $1 for update"#,
        move_id
    )
    .fetch_optional(conn)
    .await?
    .ok_or(Error::MoveNotFound)
}

async fn set_status(conn: &mut PgConnection, move_id: Uuid, status: RosterMoveStatus) -> Result<()> {
    sqlx::query!("update roster_moves set status = $2 where id = $1", move_id, status as _).execute(conn).await?;
    Ok(())
}

/// Événement `move.pending_staff` : le mouvement entre dans la file « à traiter » du staff.
async fn enqueue_pending_staff(conn: &mut PgConnection, org: Uuid, move_id: Uuid) -> Result<()> {
    enqueue_bot_event(conn, org, "move.pending_staff", &serde_json::json!({ "move_id": move_id })).await?;
    Ok(())
}

/// Réponse du joueur concerné : `pending_player` → `pending_staff` (accepté) ou `rejected`.
pub async fn respond_to_move(db: &Db, move_id: Uuid, user_id: Uuid, accept: bool, now: Timestamp) -> Result<()> {
    let mut tx = db.begin().await?;
    let m = lock_move(&mut tx, move_id).await?;
    if m.user_id != user_id {
        return Err(Error::NotMovePlayer);
    }
    if m.status != RosterMoveStatus::PendingPlayer {
        return Err(Error::InvalidTransition("le mouvement n'attend pas la réponse du joueur".into()));
    }
    assert_in_season(&mut tx, m.season_id, now).await?;
    set_status(&mut tx, move_id, if accept { RosterMoveStatus::PendingStaff } else { RosterMoveStatus::Rejected }).await?;
    if accept {
        enqueue_pending_staff(&mut tx, m.organization_id, move_id).await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Départ demandé par le joueur lui-même ou par un capitaine de l'équipe ; directement en attente du staff.
pub async fn request_leave(db: &Db, season_team_id: Uuid, user_id: Uuid, by_user_id: Uuid, now: Timestamp) -> Result<Uuid> {
    let mut tx = db.begin().await?;
    let (season_id, org) = season_of(&mut tx, season_team_id).await?;
    assert_in_season(&mut tx, season_id, now).await?;
    if by_user_id != user_id {
        assert_captain(&mut tx, by_user_id, season_team_id).await?;
    }
    let member = sqlx::query_scalar!(
        "select exists (select 1 from roster_entries where season_team_id = $1 and user_id = $2 and left_at is null)",
        season_team_id,
        user_id
    )
    .fetch_one(&mut *tx)
    .await?;
    if member != Some(true) {
        return Err(Error::NotAMember);
    }
    assert_no_pending(&mut tx, season_id, user_id).await?;
    let size = roster_size(&mut tx, season_team_id).await?;
    classify_leave(size, RosterPhase::InSeason, LeaveBy::Member).map_err(Error::RosterRule)?;
    let id = sqlx::query_scalar!(
        "insert into roster_moves (organization_id, season_id, kind, user_id, from_season_team_id, status)
         values ($1, $2, 'leave', $3, $4, 'pending_staff') returning id",
        org,
        season_id,
        user_id,
        season_team_id
    )
    .fetch_one(&mut *tx)
    .await?;
    enqueue_pending_staff(&mut tx, org, id).await?;
    tx.commit().await?;
    Ok(id)
}

/// Issue d'une décision du staff, pour notifier les équipes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MoveDecision {
    pub from: Option<Uuid>,
    pub to: Option<Uuid>,
    /// Équipe quittée par son dernier joueur lié au compte Nintendo (départ ou transfert approuvé) alors que
    /// l'organisation impose l'import : l'alerte capitaine + staff (`team.no_nintendo_link`) est enfilée dans la décision.
    pub unlinked_team: Option<Uuid>,
}

/// Décision du staff (rôle vérifié par l'appelant). Approbation : règles revérifiées puis roster mis à jour.
pub async fn decide_move(db: &Db, move_id: Uuid, staff_user_id: Uuid, approve: bool, now: Timestamp) -> Result<MoveDecision> {
    let mut tx = db.begin().await?;
    let m = lock_move(&mut tx, move_id).await?;
    if m.status != RosterMoveStatus::PendingStaff {
        return Err(Error::InvalidTransition("le mouvement n'attend pas la validation du staff".into()));
    }
    assert_in_season(&mut tx, m.season_id, now).await?;
    let mut consumes_quota = false;
    if approve {
        // Verrou des équipes (ordre d'id fixe, contre les deadlocks) : sérialise les approbations concurrentes
        // qui relisent quotas et taille de roster.
        let teams: Vec<Uuid> = m.from.into_iter().chain(m.to).collect();
        sqlx::query!("select id from season_teams where id = any($1) order by id for update", &teams).fetch_all(&mut *tx).await?;
        // Une approbation ferme l'entrée active du joueur (départ ou transfert).
        if m.kind == RosterMoveKind::Leave {
            let size = roster_size(&mut tx, m.from.ok_or(Error::TeamNotFound)?).await?;
            classify_leave(size, RosterPhase::InSeason, LeaveBy::Staff).map_err(Error::RosterRule)?;
        } else {
            let to = m.to.ok_or(Error::TeamNotFound)?;
            let player = player_ctx(&mut tx, m.season_id, m.user_id).await?;
            let target = team_ctx(&mut tx, to).await?;
            let JoinClass { consumes_quota: q, .. } =
                classify_join(&player, &target, RosterPhase::InSeason, false).map_err(Error::RosterRule)?;
            consumes_quota = q;
        }
        let closed = sqlx::query!(
            "update roster_entries set left_at = $3 where season_id = $1 and user_id = $2 and left_at is null",
            m.season_id,
            m.user_id,
            ts(now) as _
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if m.kind == RosterMoveKind::Leave && closed == 0 {
            return Err(Error::NotAMember);
        }
        if let Some(to) = m.to {
            sqlx::query!(
                "insert into roster_entries (organization_id, season_id, season_team_id, user_id, is_captain, joined_at)
                 select organization_id, season_id, id, $2, false, $3 from season_teams where id = $1",
                to,
                m.user_id,
                ts(now) as _
            )
            .execute(&mut *tx)
            .await?;
        }
    }
    sqlx::query!(
        "update roster_moves set status = $2, consumes_quota = $3, decided_by = $4, decided_at = $5 where id = $1",
        move_id,
        if approve { RosterMoveStatus::Approved } else { RosterMoveStatus::Rejected } as _,
        consumes_quota,
        staff_user_id,
        ts(now) as _
    )
    .execute(&mut *tx)
    .await?;
    if approve && m.kind == RosterMoveKind::Transfer {
        enqueue_bot_event(&mut tx, m.organization_id, "move.approved", &serde_json::json!({ "move_id": move_id })).await?;
    }
    let mut unlinked_team = None;
    if let (true, Some(from)) = (approve, m.from) {
        let was_linked = sqlx::query_scalar!("select exists (select 1 from nintendo_links where user_id = $1)", m.user_id)
            .fetch_one(&mut *tx)
            .await?
            == Some(true);
        if was_linked {
            unlinked_team = enqueue_teams_without_link(&mut tx, &[from]).await?.first().copied();
        }
    }
    tx.commit().await?;
    Ok(MoveDecision { from: m.from, to: m.to, unlinked_team })
}

async fn list(
    db: &Db,
    org: Option<Uuid>,
    division: Option<Uuid>,
    user: Option<Uuid>,
    team: Option<Uuid>,
    status: Option<RosterMoveStatus>,
) -> Result<Vec<MoveInfo>> {
    Ok(sqlx::query_as!(
        MoveInfo,
        r#"select m.id, m.kind as "kind: _", m.status as "status: _", m.consumes_quota, m.user_id, u.discord_username,
                  m.from_season_team_id, ft.name as "from_team?", fd.name as "from_division?",
                  m.to_season_team_id, tt.name as "to_team?", td.name as "to_division?", m.created_at as "created_at: _"
           from roster_moves m join users u on u.id = m.user_id
           left join season_teams fs on fs.id = m.from_season_team_id left join teams ft on ft.id = fs.team_id
           left join divisions fd on fd.id = fs.division_id
           left join season_teams ts on ts.id = m.to_season_team_id left join teams tt on tt.id = ts.team_id
           left join divisions td on td.id = ts.division_id
           where ($1::uuid is null or m.organization_id = $1)
             and ($2::uuid is null or fs.division_id = $2 or ts.division_id = $2)
             and ($3::uuid is null or m.user_id = $3)
             and ($4::uuid is null or m.from_season_team_id = $4 or m.to_season_team_id = $4)
             and ($5::roster_move_status is null or m.status = $5)
           order by m.created_at"#,
        org,
        division,
        user,
        team,
        status as _
    )
    .fetch_all(db)
    .await?)
}

/// File « à traiter » du staff : mouvements `pending_staff`, éventuellement d'une division.
pub async fn pending_moves(db: &Db, organization_id: Uuid, division_id: Option<Uuid>) -> Result<Vec<MoveInfo>> {
    list(db, Some(organization_id), division_id, None, None, Some(RosterMoveStatus::PendingStaff)).await
}

/// Mouvements en attente de la réponse du joueur.
pub async fn moves_for_player(db: &Db, user_id: Uuid) -> Result<Vec<MoveInfo>> {
    list(db, None, None, Some(user_id), None, Some(RosterMoveStatus::PendingPlayer)).await
}

/// Historique de l'équipe (entrants et sortants) avec quotas consommés et restants.
pub async fn moves_for_team(db: &Db, season_team_id: Uuid) -> Result<TeamMoves> {
    let moves = list(db, None, None, None, Some(season_team_id), None).await?;
    let used = |kind| {
        moves
            .iter()
            .filter(|m| {
                m.kind == kind
                    && m.status == RosterMoveStatus::Approved
                    && m.consumes_quota
                    && m.to_season_team_id == Some(season_team_id)
            })
            .count() as i64
    };
    let (adds_used, transfers_in_used) = (used(RosterMoveKind::Add), used(RosterMoveKind::Transfer));
    Ok(TeamMoves {
        moves,
        adds_used,
        transfers_in_used,
        adds_left: (ADD_QUOTA - adds_used).max(0),
        transfers_left: (TRANSFER_QUOTA - transfers_in_used).max(0),
    })
}
