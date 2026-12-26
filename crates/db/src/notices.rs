//! Lectures des gestionnaires d'événements du bot (annonces, notifications staff) : tout ce qu'il faut pour écrire un message.

use splat_core::score::Score;
use uuid::Uuid;

use crate::scores::match_result;
use crate::{Db, MatchStatus, Result, WeekKind};

#[derive(Debug, Clone)]
pub struct MatchNotice {
    pub organization_id: Uuid,
    pub division_id: Uuid,
    pub results_channel_id: Option<String>,
    pub week_index: i32,
    pub week_kind: WeekKind,
    /// Match de tournoi : on parle de tour, pas de semaine.
    pub tournament: bool,
    pub team_a: String,
    pub team_b: String,
    pub status: MatchStatus,
    pub score: Option<Score>,
    /// Nom de l'équipe forfait, si le match est un forfait.
    pub forfeit_team: Option<String>,
}

pub async fn match_notice(db: &Db, match_id: Uuid) -> Result<Option<MatchNotice>> {
    let Some(m) = sqlx::query!(
        r#"select m.organization_id, m.division_id, d.results_channel_id, w.index as week_index,
                  w.kind as "week_kind: WeekKind", s.kind = 'tournament' as "tournament!",
                  ta.name as team_a, tb.name as team_b, m.forfeit_loser
           from matches m
           join divisions d on d.id = m.division_id join seasons s on s.id = d.season_id
           join weeks w on w.id = m.week_id
           join season_teams sa on sa.id = m.team_a_id join teams ta on ta.id = sa.team_id
           join season_teams sb on sb.id = m.team_b_id join teams tb on tb.id = sb.team_id
           where m.id = $1 and match_visible(m)"#,
        match_id
    )
    .fetch_optional(db)
    .await?
    else {
        return Ok(None);
    };
    let r = match_result(db, match_id).await?;
    let forfeit_team = match m.forfeit_loser.as_deref() {
        Some("A") => Some(m.team_a.clone()),
        Some(_) => Some(m.team_b.clone()),
        None => None,
    };
    Ok(Some(MatchNotice {
        organization_id: m.organization_id,
        division_id: m.division_id,
        results_channel_id: m.results_channel_id,
        week_index: m.week_index,
        week_kind: m.week_kind,
        tournament: m.tournament,
        team_a: m.team_a,
        team_b: m.team_b,
        status: r.status,
        score: r.score,
        forfeit_team,
    }))
}

/// Match de pré-saison « non joué », pour le message au staff.
#[derive(Debug, Clone)]
pub struct NotPlayedNotice {
    pub team_a: String,
    pub team_b: String,
    pub week_index: i32,
    /// Match libre : son échéance est la fin de la pré-saison, pas celle de sa semaine.
    pub free: bool,
}

/// Ceux de `match_ids` encore « non joués », matchs proposés d'abord, par semaine.
pub async fn not_played_notices(db: &Db, match_ids: &[Uuid]) -> Result<Vec<NotPlayedNotice>> {
    Ok(sqlx::query_as!(
        NotPlayedNotice,
        r#"select ta.name as team_a, tb.name as team_b, w.index as week_index,
                  m.preseason_origin is not distinct from 'free' as "free!"
           from matches m
           join weeks w on w.id = m.week_id
           join season_teams sa on sa.id = m.team_a_id join teams ta on ta.id = sa.team_id
           join season_teams sb on sb.id = m.team_b_id join teams tb on tb.id = sb.team_id
           where m.id = any($1) and m.status = 'not_played'
           order by 4, w.index, ta.name, tb.name, m.id"#,
        match_ids
    )
    .fetch_all(db)
    .await?)
}

/// Raison d'un litige (le plus récent ouvert pour ce match si `dispute_id` est inconnu : jamais le cas ici).
pub async fn dispute_reason(db: &Db, dispute_id: Uuid) -> Result<Option<String>> {
    Ok(sqlx::query_scalar!("select reason from disputes where id = $1", dispute_id).fetch_optional(db).await?)
}

/// Où et qui notifier côté staff pour une division.
#[derive(Debug, Clone, Default)]
pub struct StaffTarget {
    pub channel_id: Option<String>,
    pub role_id: Option<String>,
    /// Identifiants Discord des référents de la division.
    pub referents: Vec<String>,
}

pub async fn staff_target(db: &Db, organization_id: Uuid, division_id: Option<Uuid>) -> Result<StaffTarget> {
    let org = sqlx::query!("select staff_channel_id, staff_role_id from organizations where id = $1", organization_id)
        .fetch_optional(db)
        .await?;
    let referents = sqlx::query_scalar!(
        "select u.discord_id from division_staff s join users u on u.id = s.user_id
         where s.division_id = $1 order by s.created_at, u.id",
        division_id
    )
    .fetch_all(db)
    .await?;
    Ok(StaffTarget {
        channel_id: org.as_ref().and_then(|o| o.staff_channel_id.clone()),
        role_id: org.and_then(|o| o.staff_role_id),
        referents,
    })
}

#[derive(Debug, Clone)]
pub struct MoveNotice {
    pub organization_id: Uuid,
    pub division_id: Option<Uuid>,
    pub kind: crate::RosterMoveKind,
    pub player: String,
    pub from_season_team_id: Option<Uuid>,
    pub from_team: Option<String>,
    pub to_team: Option<String>,
}

pub async fn move_notice(db: &Db, move_id: Uuid) -> Result<Option<MoveNotice>> {
    Ok(sqlx::query_as!(
        MoveNotice,
        r#"select m.organization_id, coalesce(ts.division_id, fs.division_id) as division_id, m.kind as "kind: _",
                  u.discord_username as player, m.from_season_team_id, ft.name as "from_team?", tt.name as "to_team?"
           from roster_moves m join users u on u.id = m.user_id
           left join season_teams fs on fs.id = m.from_season_team_id left join teams ft on ft.id = fs.team_id
           left join season_teams ts on ts.id = m.to_season_team_id left join teams tt on tt.id = ts.team_id
           where m.id = $1"#,
        move_id
    )
    .fetch_optional(db)
    .await?)
}

#[derive(Debug, Clone)]
pub struct PostponementNotice {
    pub organization_id: Uuid,
    pub division_id: Uuid,
    pub match_id: Uuid,
    pub requester: String,
    pub team_a: String,
    pub team_b: String,
    pub week_index: i32,
}

pub async fn postponement_notice(db: &Db, postponement_id: Uuid) -> Result<Option<PostponementNotice>> {
    Ok(sqlx::query_as!(
        PostponementNotice,
        r#"select p.organization_id, m.division_id, m.id as match_id, rt.name as requester, ta.name as team_a, tb.name as team_b,
                  w.index as week_index
           from postponements p
           join matches m on m.id = p.match_id
           join weeks w on w.id = m.week_id
           join season_teams rs on rs.id = p.season_team_id join teams rt on rt.id = rs.team_id
           join season_teams sa on sa.id = m.team_a_id join teams ta on ta.id = sa.team_id
           join season_teams sb on sb.id = m.team_b_id join teams tb on tb.id = sb.team_id
           where p.id = $1"#,
        postponement_id
    )
    .fetch_optional(db)
    .await?)
}

/// Où prévenir une équipe : fil du match le plus récent, sinon ses capitaines actuels (identifiants Discord).
#[derive(Debug, Clone, Default)]
pub struct TeamTarget {
    pub thread_id: Option<String>,
    pub captains: Vec<String>,
}

pub async fn team_target(db: &Db, season_team_id: Uuid) -> Result<TeamTarget> {
    let thread_id = sqlx::query_scalar!(
        "select m.discord_thread_id from matches m join weeks w on w.id = m.week_id
         where (m.team_a_id = $1 or m.team_b_id = $1) and m.discord_thread_id is not null and match_visible(m)
         order by w.starts_at desc, m.created_at desc, m.id limit 1",
        season_team_id
    )
    .fetch_optional(db)
    .await?
    .flatten();
    let captains = sqlx::query_scalar!(
        "select u.discord_id from roster_entries r join users u on u.id = r.user_id
         where r.season_team_id = $1 and r.is_captain and r.left_at is null order by r.joined_at, u.id",
        season_team_id
    )
    .fetch_all(db)
    .await?;
    Ok(TeamTarget { thread_id, captains })
}

/// Équipe de saison à nommer dans une notification.
#[derive(Debug, Clone)]
pub struct TeamNotice {
    pub organization_id: Uuid,
    pub division_id: Option<Uuid>,
    pub name: String,
}

pub async fn team_notice(db: &Db, season_team_id: Uuid) -> Result<Option<TeamNotice>> {
    Ok(sqlx::query_as!(
        TeamNotice,
        "select st.organization_id, st.division_id, t.name from season_teams st join teams t on t.id = st.team_id
         where st.id = $1",
        season_team_id
    )
    .fetch_optional(db)
    .await?)
}

/// Semaine dont le classement du lundi reste à poster.
#[derive(Debug, Clone)]
pub struct StandingsDue {
    pub week_id: Uuid,
    pub division_id: Uuid,
    pub index: i32,
    pub kind: WeekKind,
    /// Type de la semaine précédente (`index - 1`), si elle existe.
    pub prev_kind: Option<WeekKind>,
    pub results_channel_id: Option<String>,
}

/// Semaines régulières ou de rattrapage (ni barrage ni playoffs) d'`index >= 2` commencées, dont le classement n'est pas posté, saisons en cours seulement.
/// Par division, de la plus ancienne à la plus récente.
pub async fn standings_due(db: &Db, now: jiff::Timestamp) -> Result<Vec<StandingsDue>> {
    Ok(sqlx::query_as!(
        StandingsDue,
        r#"select w.id as week_id, w.division_id, w.index, w.kind as "kind: _", p.kind as "prev_kind?: _",
                  d.results_channel_id
           from weeks w
           join divisions d on d.id = w.division_id
           join seasons s on s.id = d.season_id
           left join weeks p on p.division_id = w.division_id and p.index = w.index - 1
           where s.status = 'running' and w.kind in ('regular', 'catchup') and w.index >= 2 and w.starts_at <= $1 and w.standings_posted_at is null
           order by w.division_id, w.index"#,
        crate::ts(now) as _
    )
    .fetch_all(db)
    .await?)
}

/// À appeler après l'envoi réussi. Idempotent : une semaine déjà marquée garde son horodatage.
pub async fn mark_standings_posted(db: &Db, week_ids: &[Uuid], now: jiff::Timestamp) -> Result<()> {
    sqlx::query!(
        "update weeks set standings_posted_at = $2 where id = any($1) and standings_posted_at is null",
        week_ids,
        crate::ts(now) as _
    )
    .execute(db)
    .await?;
    Ok(())
}
