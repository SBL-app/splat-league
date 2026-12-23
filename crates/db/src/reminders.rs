//! Relance du jeudi et rappel 1 h avant le match (#94) : matchs à traiter et marquage une fois le message envoyé.

use uuid::Uuid;

use crate::{Db, Result, Ts};

/// Match `unscheduled` avec fil, d'une semaine en cours d'une saison `running` (pré-saison : inscriptions comprises), pas
/// encore relancé. Un match libre est relancé la dernière semaine de la pré-saison, celle de son échéance.
/// Le jeudi dépend du fuseau : la tâche filtre avec `starts_at` et `timezone`.
#[derive(Debug, Clone)]
pub struct NudgeCandidate {
    pub match_id: Uuid,
    pub thread_id: String,
    pub team_a_id: Uuid,
    pub team_b_id: Uuid,
    pub week_starts_at: Ts,
    pub timezone: String,
    /// Sans horaire, le match passera « non joué » (ni report ni forfait).
    pub preseason: bool,
}

pub async fn nudge_candidates(db: &Db, now: jiff::Timestamp) -> Result<Vec<NudgeCandidate>> {
    Ok(sqlx::query_as!(
        NudgeCandidate,
        r#"select m.id as match_id, m.discord_thread_id as "thread_id!", m.team_a_id, m.team_b_id,
                  w.starts_at as "week_starts_at: Ts", o.timezone, m.kind = 'preseason' as "preseason!"
           from matches m
           join weeks w on w.id = case when m.preseason_origin = 'free'
               then (select x.id from weeks x where x.division_id = m.division_id order by x.index desc limit 1) else m.week_id end
           join divisions d on d.id = m.division_id
           join seasons s on s.id = d.season_id
           join organizations o on o.id = m.organization_id
           where (s.status = 'running' or (m.kind = 'preseason' and s.status = 'registration')) and match_visible(m) and m.status = 'unscheduled' and m.nudge_sent_at is null
             and m.discord_thread_id is not null and w.starts_at <= $1 and w.ends_at >= $1
           order by w.starts_at, m.id"#,
        crate::ts(now) as _
    )
    .fetch_all(db)
    .await?)
}

/// À appeler après l'envoi réussi. Idempotent.
pub async fn mark_nudge_sent(db: &Db, match_id: Uuid, now: jiff::Timestamp) -> Result<()> {
    sqlx::query!("update matches set nudge_sent_at = $2 where id = $1 and nudge_sent_at is null", match_id, crate::ts(now) as _)
        .execute(db)
        .await?;
    Ok(())
}

/// Match `scheduled` avec fil, saison `running` (pré-saison : inscriptions comprises), dont l'heure tombe dans l'heure qui vient, pas encore rappelé.
#[derive(Debug, Clone)]
pub struct ReminderCandidate {
    pub match_id: Uuid,
    pub thread_id: String,
    pub scheduled_at: Ts,
    pub timezone: String,
    /// Identifiants Discord du roster actif des deux équipes.
    pub members: Vec<String>,
}

pub async fn reminder_candidates(db: &Db, now: jiff::Timestamp) -> Result<Vec<ReminderCandidate>> {
    Ok(sqlx::query_as!(
        ReminderCandidate,
        r#"select m.id as match_id, m.discord_thread_id as "thread_id!", m.scheduled_at as "scheduled_at!: Ts", o.timezone,
                  array(select u.discord_id from roster_entries r join users u on u.id = r.user_id
                        where r.season_team_id in (m.team_a_id, m.team_b_id) and r.left_at is null
                        order by r.season_team_id = m.team_b_id, u.discord_id) as "members!"
           from matches m
           join divisions d on d.id = m.division_id
           join seasons s on s.id = d.season_id
           join organizations o on o.id = m.organization_id
           where (s.status = 'running' or (m.kind = 'preseason' and s.status = 'registration')) and match_visible(m) and m.status = 'scheduled' and m.reminder_sent_at is null
             and m.discord_thread_id is not null
             and m.scheduled_at - interval '1 hour' <= $1 and $1 < m.scheduled_at
           order by m.scheduled_at, m.id"#,
        crate::ts(now) as _
    )
    .fetch_all(db)
    .await?)
}

/// À appeler après l'envoi réussi. Idempotent.
pub async fn mark_reminder_sent(db: &Db, match_id: Uuid, now: jiff::Timestamp) -> Result<()> {
    sqlx::query!(
        "update matches set reminder_sent_at = $2 where id = $1 and reminder_sent_at is null",
        match_id,
        crate::ts(now) as _
    )
    .execute(db)
    .await?;
    Ok(())
}
