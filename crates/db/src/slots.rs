//! Planification : créneaux proposés, acceptation, heure du match fixée (SPEC §7).

use jiff::Timestamp;
use splat_core::Side;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::bot_events::{Origin, enqueue_bot_event};
use crate::teams::is_captain;
use crate::{Db, Error, MatchStatus, Result, SlotStatus, Ts, ts};

/// Comme `teams::captain_side`, mais sur la connexion de la transaction (pas de seconde connexion du pool).
async fn side_of(conn: &mut PgConnection, user_id: Uuid, m: &MatchRow) -> Result<Option<Side>> {
    if is_captain(conn, user_id, m.team_a_id).await? {
        return Ok(Some(Side::A));
    }
    Ok(is_captain(conn, user_id, m.team_b_id).await?.then_some(Side::B))
}

struct MatchRow {
    organization_id: Uuid,
    team_a_id: Uuid,
    team_b_id: Uuid,
    status: MatchStatus,
    week_starts_at: Ts,
    /// Fin de la semaine, ou de la pré-saison pour un match libre.
    deadline: Ts,
    free: bool,
}

/// Verrouille le match pour la durée de la transaction et lit sa semaine actuelle. Un match en brouillon est introuvable.
async fn lock_match(conn: &mut PgConnection, match_id: Uuid) -> Result<MatchRow> {
    // Verrou seul d'abord : un `for update of m` sur la jointure ignorerait la ligne si un
    // concurrent change `week_id` (rattrapage), Postgres réévaluant avec l'ancienne semaine.
    sqlx::query_scalar!("select id from matches where id = $1 for update", match_id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or(Error::MatchNotFound)?;
    sqlx::query_as!(
        MatchRow,
        r#"select m.organization_id, m.team_a_id, m.team_b_id, m.status as "status: MatchStatus",
                  w.starts_at as "week_starts_at: Ts",
                  case when m.preseason_origin = 'free' then (select max(x.ends_at) from weeks x where x.division_id = m.division_id) else w.ends_at end as "deadline!: Ts",
                  m.preseason_origin is not distinct from 'free' as "free!"
           from matches m join weeks w on w.id = m.week_id
           where m.id = $1 and match_visible(m)"#,
        match_id
    )
    .fetch_optional(conn)
    .await?
    .ok_or(Error::MatchNotFound)
}

struct SlotRow {
    match_id: Uuid,
    proposed_by: Uuid,
    starts_at: Ts,
    status: SlotStatus,
}

async fn load_slot(conn: &mut PgConnection, slot_id: Uuid) -> Result<SlotRow> {
    sqlx::query_as!(
        SlotRow,
        r#"select match_id, proposed_by, starts_at as "starts_at: Ts", status as "status: SlotStatus"
           from slot_proposals where id = $1"#,
        slot_id
    )
    .fetch_optional(conn)
    .await?
    .ok_or(Error::SlotNotFound)
}

/// Un capitaine d'une des deux équipes propose un créneau dans la semaine du match (match libre : jusqu'à la fin de la
/// pré-saison), dans le futur.
/// Enfile `slot.proposed` `{match_id, slot_id, origin}`.
pub async fn propose_slot(
    db: &Db,
    match_id: Uuid,
    by_user_id: Uuid,
    starts_at: Timestamp,
    now: Timestamp,
    origin: Origin,
) -> Result<Uuid> {
    let mut tx = db.begin().await?;
    let m = lock_match(&mut tx, match_id).await?;
    if side_of(&mut tx, by_user_id, &m).await?.is_none() {
        return Err(Error::NotCaptain);
    }
    if m.status != MatchStatus::Unscheduled {
        return Err(Error::MatchNotSchedulable);
    }
    if starts_at <= now || starts_at < m.week_starts_at.to_jiff() || starts_at > m.deadline.to_jiff() {
        return Err(if m.free { Error::SlotAfterPreseason } else { Error::SlotOutOfWeek });
    }
    let id = sqlx::query_scalar!(
        "insert into slot_proposals (organization_id, match_id, proposed_by, starts_at)
         select organization_id, id, $2, $3 from matches where id = $1 returning id",
        match_id,
        by_user_id,
        ts(starts_at) as _
    )
    .fetch_one(&mut *tx)
    .await?;
    let payload = serde_json::json!({ "match_id": match_id, "slot_id": id, "origin": origin.as_str() });
    enqueue_bot_event(&mut tx, m.organization_id, "slot.proposed", &payload).await?;
    tx.commit().await?;
    Ok(id)
}

/// Seul l'auteur retire son créneau, tant qu'il est ouvert.
pub async fn withdraw_slot(db: &Db, slot_id: Uuid, by_user_id: Uuid) -> Result<()> {
    let mut tx = db.begin().await?;
    let slot = load_slot(&mut tx, slot_id).await?;
    if slot.proposed_by != by_user_id {
        return Err(Error::NotSlotAuthor);
    }
    let done = sqlx::query!("update slot_proposals set status = 'withdrawn' where id = $1 and status = 'open'", slot_id)
        .execute(&mut *tx)
        .await?;
    if done.rows_affected() == 0 {
        return Err(Error::SlotNotOpen);
    }
    tx.commit().await?;
    Ok(())
}

/// Le capitaine de l'autre équipe accepte : l'heure est fixée, les autres créneaux ouverts sont retirés.
/// Enfile `slot.accepted` `{match_id, slot_id, origin}`.
pub async fn accept_slot(db: &Db, slot_id: Uuid, by_user_id: Uuid, now: Timestamp, origin: Origin) -> Result<()> {
    let mut tx = db.begin().await?;
    let slot = load_slot(&mut tx, slot_id).await?;
    let m = lock_match(&mut tx, slot.match_id).await?;
    let side = side_of(&mut tx, by_user_id, &m).await?.ok_or(Error::NotCaptain)?;
    // ponytail: si l'auteur a quitté le capitanat (None), tout capitaine du match peut accepter.
    if side_of(&mut tx, slot.proposed_by, &m).await? == Some(side) {
        return Err(Error::NotOpponentCaptain);
    }
    if slot.status != SlotStatus::Open || slot.starts_at.to_jiff() <= now {
        return Err(Error::SlotNotOpen);
    }
    if m.status != MatchStatus::Unscheduled {
        return Err(Error::MatchNotSchedulable);
    }
    // Garde sur le statut : un retrait concurrent validé entre la lecture et ici laisse 0 ligne.
    let done = sqlx::query!("update slot_proposals set status = 'accepted' where id = $1 and status = 'open'", slot_id)
        .execute(&mut *tx)
        .await?;
    if done.rows_affected() == 0 {
        return Err(Error::SlotNotOpen);
    }
    sqlx::query!("update slot_proposals set status = 'withdrawn' where match_id = $1 and status = 'open'", slot.match_id)
        .execute(&mut *tx)
        .await?;
    set_schedule(&mut tx, slot.match_id, slot.starts_at.to_jiff()).await?;
    let payload = serde_json::json!({ "match_id": slot.match_id, "slot_id": slot_id, "origin": origin.as_str() });
    enqueue_bot_event(&mut tx, m.organization_id, "slot.accepted", &payload).await?;
    tx.commit().await?;
    Ok(())
}

async fn set_schedule(conn: &mut PgConnection, match_id: Uuid, starts_at: Timestamp) -> Result<()> {
    // Nouvelle heure : rappel à refaire (#94).
    sqlx::query!(
        "update matches set scheduled_at = $2, status = 'scheduled',
                reminder_sent_at = case when scheduled_at is distinct from $2 then null else reminder_sent_at end
         where id = $1",
        match_id,
        ts(starts_at) as _
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Le staff fixe ou déplace l'heure d'un match `unscheduled` ou `scheduled`, sans contrainte de semaine.
/// Enfile `match.scheduled_by_staff` `{match_id}` (toujours depuis le site).
// ponytail: `staff_user_id` non historisé (aucune colonne, pas de migration) ; à ajouter avec un journal d'audit.
pub async fn staff_set_schedule(db: &Db, match_id: Uuid, starts_at: Timestamp, _staff_user_id: Uuid) -> Result<()> {
    let mut tx = db.begin().await?;
    let m = lock_match(&mut tx, match_id).await?;
    if !matches!(m.status, MatchStatus::Unscheduled | MatchStatus::Scheduled) {
        return Err(Error::MatchNotSchedulable);
    }
    sqlx::query!("update slot_proposals set status = 'withdrawn' where match_id = $1 and status = 'open'", match_id)
        .execute(&mut *tx)
        .await?;
    set_schedule(&mut tx, match_id, starts_at).await?;
    enqueue_bot_event(&mut tx, m.organization_id, "match.scheduled_by_staff", &serde_json::json!({ "match_id": match_id }))
        .await?;
    tx.commit().await?;
    Ok(())
}

#[derive(Debug, Clone)]
pub struct SlotView {
    pub id: Uuid,
    pub match_id: Uuid,
    pub proposed_by: Uuid,
    pub proposer_name: String,
    /// Équipe (du match) dont l'auteur est capitaine actif ; `None` s'il a quitté l'équipe.
    pub team_id: Option<Uuid>,
    pub team_name: Option<String>,
    pub starts_at: Ts,
    pub status: SlotStatus,
    pub created_at: Ts,
    /// Message du créneau dans le fil du match, posté par le bot.
    pub discord_message_id: Option<String>,
}

/// Créneaux d'un match, du plus récent au plus ancien.
pub async fn match_slots(db: &Db, match_id: Uuid) -> Result<Vec<SlotView>> {
    Ok(sqlx::query_as!(
        SlotView,
        r#"select sp.id, sp.match_id, sp.proposed_by, u.discord_username as proposer_name,
                  t.id as "team_id?", t.name as "team_name?",
                  sp.starts_at as "starts_at: Ts", sp.status as "status: SlotStatus", sp.created_at as "created_at: Ts",
                  sp.discord_message_id
           from slot_proposals sp
           join matches m on m.id = sp.match_id
           join users u on u.id = sp.proposed_by
           left join roster_entries re on re.user_id = sp.proposed_by and re.left_at is null and re.is_captain
                and re.season_team_id in (m.team_a_id, m.team_b_id)
           left join season_teams st on st.id = re.season_team_id
           left join teams t on t.id = st.team_id
           where sp.match_id = $1 and match_visible(m)
           order by sp.created_at desc, sp.id"#,
        match_id
    )
    .fetch_all(db)
    .await?)
}

/// Créneaux ouverts qui attendent la réponse d'une équipe dont l'utilisateur est capitaine.
pub async fn open_slots_for_user(db: &Db, user_id: Uuid) -> Result<Vec<SlotView>> {
    Ok(sqlx::query_as!(
        SlotView,
        r#"select sp.id, sp.match_id, sp.proposed_by, u.discord_username as proposer_name,
                  t.id as "team_id?", t.name as "team_name?",
                  sp.starts_at as "starts_at: Ts", sp.status as "status: SlotStatus", sp.created_at as "created_at: Ts",
                  sp.discord_message_id
           from slot_proposals sp
           join matches m on m.id = sp.match_id and m.status = 'unscheduled'
           join users u on u.id = sp.proposed_by
           join roster_entries me on me.user_id = $1 and me.left_at is null and me.is_captain
                and me.season_team_id in (m.team_a_id, m.team_b_id)
           left join roster_entries re on re.user_id = sp.proposed_by and re.left_at is null and re.is_captain
                and re.season_team_id in (m.team_a_id, m.team_b_id)
           left join season_teams st on st.id = re.season_team_id
           left join teams t on t.id = st.team_id
           where sp.status = 'open' and match_visible(m) and re.season_team_id is distinct from me.season_team_id
           order by sp.starts_at, sp.id"#,
        user_id
    )
    .fetch_all(db)
    .await?)
}

/// Enregistre le message du créneau dans le fil. Sans effet s'il en a déjà un.
pub async fn set_slot_message(db: &Db, slot_id: Uuid, message_id: &str) -> Result<()> {
    sqlx::query!(
        "update slot_proposals set discord_message_id = $2 where id = $1 and discord_message_id is null",
        slot_id,
        message_id
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Match d'un créneau.
pub async fn slot_match_id(db: &Db, slot_id: Uuid) -> Result<Option<Uuid>> {
    Ok(sqlx::query_scalar!("select match_id from slot_proposals where id = $1", slot_id).fetch_optional(db).await?)
}
