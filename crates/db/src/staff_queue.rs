//! File « à traiter » du staff (SPEC §3, §10) : litiges ouverts et matchs en « décision du staff ».
//!
//! Lecture seule ; les décisions passent par `scores::staff_set_result` et `scores::resolve_dispute_keep_score`.
//! Contrat d'autorisation : le rôle staff et l'appartenance à l'organisation sont contrôlés par l'appelant.

use splat_core::postpone::StaffReason;
use splat_core::score::{Score, compute_score};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::match_scores::games_of;
use crate::{Db, MatchKind, MatchStatus, Result, Ts, WeekKind};

#[derive(Debug, Clone)]
pub struct QueueDispute {
    pub match_id: Uuid,
    pub division_name: String,
    pub team_a: String,
    pub team_b: String,
    /// Score tel que soumis (manches enregistrées).
    pub score: Option<Score>,
    pub reason: String,
    pub opened_by: Option<String>,
}

#[derive(Debug, Clone)]
pub struct QueueDecision {
    pub match_id: Uuid,
    pub division_name: String,
    pub team_a: String,
    pub team_b: String,
    pub reason: StaffReason,
    pub scheduled_at: Option<Ts>,
    /// Match déjà dans une semaine de rattrapage.
    pub in_catchup: bool,
}

/// Même ordre de décision que `splat_core::postpone::resolve_deadline` (la raison n'est pas stockée).
pub fn staff_reason(kind: MatchKind, week_kind: WeekKind, scheduled: bool) -> StaffReason {
    if kind == MatchKind::Playoff {
        StaffReason::PlayoffNotPlayed
    } else if week_kind == WeekKind::Catchup {
        StaffReason::CatchupNotPlayed
    } else if scheduled {
        StaffReason::ScheduledNotPlayed
    } else {
        StaffReason::BothOverQuota
    }
}

/// Divisions (saisons non terminées) dont l'utilisateur est référent.
pub async fn referent_divisions(db: &Db, organization_id: Uuid, user_id: Uuid) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar!(
        "select ds.division_id from division_staff ds
         join divisions d on d.id = ds.division_id join seasons s on s.id = d.season_id
         where ds.user_id = $1 and d.organization_id = $2 and s.status <> 'finished'
         order by d.rank, d.id",
        user_id,
        organization_id
    )
    .fetch_all(db)
    .await?)
}

/// Litiges ouverts de l'organisation ; `divisions` : `None` = toutes.
pub async fn queue_disputes(db: &Db, organization_id: Uuid, divisions: Option<&[Uuid]>) -> Result<Vec<QueueDispute>> {
    let rows = sqlx::query!(
        r#"select m.id as match_id, dv.name as division_name, ta.name as team_a, tb.name as team_b,
                  d.reason, u.discord_username as "opened_by?"
           from disputes d
           join matches m on m.id = d.match_id
           join divisions dv on dv.id = m.division_id
           join season_teams sa on sa.id = m.team_a_id join teams ta on ta.id = sa.team_id
           join season_teams sb on sb.id = m.team_b_id join teams tb on tb.id = sb.team_id
           left join users u on u.id = d.opened_by
           where d.organization_id = $1 and d.status = 'open' and ($2::uuid[] is null or m.division_id = any($2))
           order by d.created_at, d.id"#,
        organization_id,
        divisions
    )
    .fetch_all(db)
    .await?;
    let ids: Vec<Uuid> = rows.iter().map(|r| r.match_id).collect();
    let mut games = games_of(&mut *db.acquire().await?, &ids).await?;
    Ok(rows
        .into_iter()
        .map(|r| QueueDispute {
            score: compute_score(&games.remove(&r.match_id).unwrap_or_default()).ok(),
            match_id: r.match_id,
            division_name: r.division_name,
            team_a: r.team_a,
            team_b: r.team_b,
            reason: r.reason,
            opened_by: r.opened_by,
        })
        .collect())
}

/// Matchs en `staff_decision` de l'organisation ; `divisions` : `None` = toutes.
pub async fn queue_decisions(db: &Db, organization_id: Uuid, divisions: Option<&[Uuid]>) -> Result<Vec<QueueDecision>> {
    Ok(sqlx::query!(
        r#"select m.id as match_id, dv.name as division_name, ta.name as team_a, tb.name as team_b,
                  m.kind as "kind: MatchKind", w.kind as "week_kind: WeekKind", m.scheduled_at as "scheduled_at: Ts"
           from matches m
           join weeks w on w.id = m.week_id
           join divisions dv on dv.id = m.division_id
           join season_teams sa on sa.id = m.team_a_id join teams ta on ta.id = sa.team_id
           join season_teams sb on sb.id = m.team_b_id join teams tb on tb.id = sb.team_id
           where m.organization_id = $1 and m.status = 'staff_decision' and ($2::uuid[] is null or m.division_id = any($2))
           order by m.created_at, m.id"#,
        organization_id,
        divisions
    )
    .fetch_all(db)
    .await?
    .into_iter()
    .map(|r| QueueDecision {
        match_id: r.match_id,
        division_name: r.division_name,
        team_a: r.team_a,
        team_b: r.team_b,
        reason: staff_reason(r.kind, r.week_kind, r.scheduled_at.is_some()),
        scheduled_at: r.scheduled_at,
        in_catchup: r.week_kind == WeekKind::Catchup,
    })
    .collect())
}

/// Nombre d'éléments à traiter dans l'organisation (lien « À traiter (n) » de l'en-tête).
pub async fn queue_count(db: &Db, organization_id: Uuid) -> Result<i64> {
    Ok(sqlx::query_scalar!(
        r#"select (select count(*) from disputes where organization_id = $1 and status = 'open')
                + (select count(*) from matches where organization_id = $1 and status = 'staff_decision')
                + (select count(*) from postponements where organization_id = $1 and status = 'pending_staff')
                + (select count(*) from roster_moves where organization_id = $1 and status = 'pending_staff')
                + (select count(*) from legacy_claims where organization_id = $1 and status = 'pending') as "n!""#,
        organization_id
    )
    .fetch_one(db)
    .await?)
}

/// Match vu par l'écran de traitement ; `organization_id` sert au cloisonnement par l'appelant.
#[derive(Debug, Clone)]
pub struct MatchHead {
    pub organization_id: Uuid,
    pub division_id: Uuid,
    pub kind: MatchKind,
    pub week_id: Uuid,
    pub division_name: String,
    pub team_a: String,
    pub team_b: String,
    pub status: MatchStatus,
}

pub async fn match_head(conn: &mut PgConnection, match_id: Uuid) -> Result<Option<MatchHead>> {
    Ok(sqlx::query_as!(
        MatchHead,
        r#"select m.organization_id, m.division_id, m.kind as "kind: _", m.week_id, dv.name as division_name, ta.name as team_a, tb.name as team_b,
                  m.status as "status: _"
           from matches m
           join divisions dv on dv.id = m.division_id
           join season_teams sa on sa.id = m.team_a_id join teams ta on ta.id = sa.team_id
           join season_teams sb on sb.id = m.team_b_id join teams tb on tb.id = sb.team_id
           where m.id = $1"#,
        match_id
    )
    .fetch_optional(conn)
    .await?)
}
