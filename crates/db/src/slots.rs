//! Planification : créneaux proposés, acceptation, heure du match fixée (SPEC §7).

use jiff::Timestamp;
use splat_core::Side;
use sqlx::PgConnection;
use uuid::Uuid;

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
    team_a_id: Uuid,
    team_b_id: Uuid,
    status: MatchStatus,
    week_starts_at: Ts,
    week_ends_at: Ts,
}

/// Verrouille le match pour la durée de la transaction et lit sa semaine actuelle.
async fn lock_match(conn: &mut PgConnection, match_id: Uuid) -> Result<MatchRow> {
    // Verrou seul d'abord : un `for update of m` sur la jointure ignorerait la ligne si un
    // concurrent change `week_id` (rattrapage), Postgres réévaluant avec l'ancienne semaine.
    sqlx::query_scalar!("select id from matches where id = $1 for update", match_id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or(Error::MatchNotFound)?;
    sqlx::query_as!(
        MatchRow,
        r#"select m.team_a_id, m.team_b_id, m.status as "status: MatchStatus",
                  w.starts_at as "week_starts_at: Ts", w.ends_at as "week_ends_at: Ts"
           from matches m join weeks w on w.id = m.week_id
           where m.id = $1"#,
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

/// Un capitaine d'une des deux équipes propose un créneau dans la semaine du match, dans le futur.
pub async fn propose_slot(db: &Db, match_id: Uuid, by_user_id: Uuid, starts_at: Timestamp, now: Timestamp) -> Result<Uuid> {
    let mut tx = db.begin().await?;
    let m = lock_match(&mut tx, match_id).await?;
    if side_of(&mut tx, by_user_id, &m).await?.is_none() {
        return Err(Error::NotCaptain);
    }
    if m.status != MatchStatus::Unscheduled {
        return Err(Error::MatchNotSchedulable);
    }
    if starts_at <= now || starts_at < m.week_starts_at.to_jiff() || starts_at > m.week_ends_at.to_jiff() {
        return Err(Error::SlotOutOfWeek);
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
pub async fn accept_slot(db: &Db, slot_id: Uuid, by_user_id: Uuid, now: Timestamp) -> Result<()> {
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
}

/// Créneaux d'un match, du plus récent au plus ancien.
pub async fn match_slots(db: &Db, match_id: Uuid) -> Result<Vec<SlotView>> {
    Ok(sqlx::query_as!(
        SlotView,
        r#"select sp.id, sp.match_id, sp.proposed_by, u.discord_username as proposer_name,
                  t.id as "team_id?", t.name as "team_name?",
                  sp.starts_at as "starts_at: Ts", sp.status as "status: SlotStatus", sp.created_at as "created_at: Ts"
           from slot_proposals sp
           join matches m on m.id = sp.match_id
           join users u on u.id = sp.proposed_by
           left join roster_entries re on re.user_id = sp.proposed_by and re.left_at is null and re.is_captain
                and re.season_team_id in (m.team_a_id, m.team_b_id)
           left join season_teams st on st.id = re.season_team_id
           left join teams t on t.id = st.team_id
           where sp.match_id = $1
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
                  sp.starts_at as "starts_at: Ts", sp.status as "status: SlotStatus", sp.created_at as "created_at: Ts"
           from slot_proposals sp
           join matches m on m.id = sp.match_id and m.status = 'unscheduled'
           join users u on u.id = sp.proposed_by
           join roster_entries me on me.user_id = $1 and me.left_at is null and me.is_captain
                and me.season_team_id in (m.team_a_id, m.team_b_id)
           left join roster_entries re on re.user_id = sp.proposed_by and re.left_at is null and re.is_captain
                and re.season_team_id in (m.team_a_id, m.team_b_id)
           left join season_teams st on st.id = re.season_team_id
           left join teams t on t.id = st.team_id
           where sp.status = 'open' and re.season_team_id is distinct from me.season_team_id
           order by sp.starts_at, sp.id"#,
        user_id
    )
    .fetch_all(db)
    .await?)
}
