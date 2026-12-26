//! Début de semaine côté bot (#86) : semaines à annoncer, matchs et membres des fils privés.

use uuid::Uuid;

use crate::{Db, MapMode, MatchStatus, Result, Ts, WeekKind};

/// Semaine en cours d'une division d'une saison en cours, ou semaine de pré-saison publiée et pas finie : pas encore
/// annoncée, ou annoncée avec un match sans fil ni annonce (tour de playoffs créé après l'annonce, adversaires échangés). Les
/// matchs libres ont leur propre annonce (`challenge.accepted`). Une semaine finie n'est jamais rattrapée : un
/// déploiement en pleine saison (ou un bot arrêté une semaine) n'annonce pas après coup les semaines passées.
#[derive(Debug, Clone)]
pub struct WeekToAnnounce {
    pub week_id: Uuid,
    pub division_id: Uuid,
    pub index: i32,
    pub kind: WeekKind,
    /// Tour d'un tournoi, dont `starts_at` est l'heure de début.
    pub tournament: bool,
    /// Matchs du tour (« Demi-finales »), renseigné par le bot.
    pub round_title: Option<String>,
    pub starts_at: Ts,
    pub ends_at: Ts,
    pub weekly_channel_id: Option<String>,
    pub announced: bool,
    /// Fuseau IANA de l'organisation, pour les dates des messages.
    pub timezone: String,
    pub map_mode: MapMode,
    /// Équipe sans match cette semaine (pré-saison, effectif impair).
    pub rest: Option<String>,
    /// Message d'annonce qui porte la ligne du repos.
    pub rest_message_id: Option<String>,
}

/// De la plus ancienne à la plus récente.
pub async fn weeks_to_announce(db: &Db, now: jiff::Timestamp) -> Result<Vec<WeekToAnnounce>> {
    announcements(db, now, None).await
}

/// Une semaine précise, due ou non : pour corriger une annonce déjà postée.
pub async fn week_announcement(db: &Db, week_id: Uuid) -> Result<Option<WeekToAnnounce>> {
    Ok(announcements(db, jiff::Timestamp::UNIX_EPOCH, Some(week_id)).await?.pop())
}

/// Un tournoi ouvre ses fils une heure avant son début, puis dès qu'un match se crée ; un tour sans match n'est pas annoncé.
async fn announcements(db: &Db, now: jiff::Timestamp, only: Option<Uuid>) -> Result<Vec<WeekToAnnounce>> {
    Ok(sqlx::query_as!(
        WeekToAnnounce,
        r#"select w.id as week_id, w.division_id, w.index,
                  w.kind as "kind: _", s.kind = 'tournament' as "tournament!",
                  null::text as round_title, w.starts_at as "starts_at: Ts",
                  w.ends_at as "ends_at: Ts", d.weekly_channel_id,
                  (w.announced_at is not null) as "announced!", o.timezone, w.map_mode as "map_mode: _",
                  (select t.name from preseason_byes b join season_teams st on st.id = b.season_team_id
                   join teams t on t.id = st.team_id where b.week_id = w.id limit 1) as rest,
                  (select a.message_id from week_announcements a where a.week_id = w.id and a.match_id is null) as rest_message_id
           from weeks w
           join divisions d on d.id = w.division_id
           join seasons s on s.id = d.season_id
           join organizations o on o.id = w.organization_id
           where case when $2::uuid is not null then w.id = $2 else w.ends_at >= $1
             and case d.kind when 'division' then s.status = 'running'
                                  and w.starts_at - case when s.kind = 'tournament' then interval '1 hour' else interval '0' end <= $1
                             else s.status in ('registration', 'running') and w.published_at is not null end
             and ((w.announced_at is null and s.kind = 'season')
                  or exists (select 1 from matches m where m.week_id = w.id and match_visible(m)
                               and m.preseason_origin is distinct from 'free'
                               and (m.discord_thread_id is null
                                    or not exists (select 1 from week_announcements a where a.week_id = w.id and a.match_id = m.id)))) end
           order by w.starts_at, w.division_id, w.index"#,
        crate::ts(now) as _,
        only
    )
    .fetch_all(db)
    .await?)
}

/// Enregistre un message d'annonce : les matchs qu'il porte, et la ligne du repos si `rest`. Un match disparu est ignoré.
pub async fn record_announcement(db: &Db, week_id: Uuid, match_ids: &[Uuid], rest: bool, message_id: &str) -> Result<()> {
    sqlx::query!(
        "insert into week_announcements (organization_id, week_id, match_id, message_id)
         select w.organization_id, w.id, x.id, $4 from weeks w
         cross join (select id from matches where id = any($2) union all select null where $3) x
         where w.id = $1 on conflict do nothing",
        week_id,
        match_ids,
        rest,
        message_id
    )
    .execute(db)
    .await?;
    Ok(())
}

/// À appeler une fois l'annonce envoyée. Idempotent.
pub async fn mark_week_announced(db: &Db, week_id: Uuid, now: jiff::Timestamp) -> Result<()> {
    sqlx::query!("update weeks set announced_at = $2 where id = $1 and announced_at is null", week_id, crate::ts(now) as _)
        .execute(db)
        .await?;
    Ok(())
}

#[derive(Debug, Clone)]
pub struct WeekMatch {
    pub match_id: Uuid,
    pub team_a: String,
    pub team_b: String,
    pub scheduled_at: Option<Ts>,
    pub thread_id: Option<String>,
    pub status: MatchStatus,
    /// Un capitaine peut demander un report (hors rattrapage, playoffs et pré-saison).
    pub postponable: bool,
    /// Déjà annoncé pour cette semaine.
    pub announced: bool,
    /// Message qui l'annonce ; `None` si inconnu.
    pub announcement_id: Option<String>,
}

/// Matchs actuellement rattachés à la semaine, reportés compris, matchs libres exclus.
pub async fn week_matches(db: &Db, week_id: Uuid) -> Result<Vec<WeekMatch>> {
    Ok(sqlx::query_as!(
        WeekMatch,
        r#"select m.id as match_id, ta.name as team_a, tb.name as team_b, m.scheduled_at as "scheduled_at: Ts",
                  m.discord_thread_id as thread_id, m.status as "status: _",
                  (w.kind <> 'catchup' and m.kind not in ('playoff', 'preseason')) as "postponable!",
                  a.id is not null as "announced!", a.message_id as "announcement_id?"
           from matches m join weeks w on w.id = m.week_id
           left join week_announcements a on a.week_id = w.id and a.match_id = m.id
           join season_teams sa on sa.id = m.team_a_id join teams ta on ta.id = sa.team_id
           join season_teams sb on sb.id = m.team_b_id join teams tb on tb.id = sb.team_id
           where m.week_id = $1 and match_visible(m) and m.preseason_origin is distinct from 'free'
           order by m.scheduled_at nulls last, ta.name, m.id"#,
        week_id
    )
    .fetch_all(db)
    .await?)
}

/// Enregistre le fil avant tout message : un crash ensuite ne recrée jamais le fil.
/// `false`, sans effet, si le match a déjà un fil ou a disparu (adversaires échangés entre-temps).
pub async fn set_match_thread(db: &Db, match_id: Uuid, thread_id: &str) -> Result<bool> {
    let done = sqlx::query!(
        "update matches set discord_thread_id = $2 where id = $1 and discord_thread_id is null",
        match_id,
        thread_id
    )
    .execute(db)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// Joueurs à retirer du fil d'un match remplacé : tous ceux passés par ces équipes, partis compris, sauf les référents
/// de la division de la semaine.
pub async fn members_to_remove(db: &Db, week_id: Uuid, season_team_ids: &[Uuid]) -> Result<Vec<String>> {
    Ok(sqlx::query_scalar!(
        "select distinct u.discord_id from roster_entries r join users u on u.id = r.user_id
         where r.season_team_id = any($2)
           and not exists (select 1 from division_staff s join weeks w on w.division_id = s.division_id
                           where w.id = $1 and s.user_id = r.user_id)
         order by u.discord_id",
        week_id,
        season_team_ids
    )
    .fetch_all(db)
    .await?)
}

/// Identifiants Discord à mettre dans le fil d'un match : roster actif des deux équipes, puis référents de la division.
pub async fn match_thread_members(db: &Db, match_id: Uuid) -> Result<Vec<String>> {
    Ok(sqlx::query_scalar!(
        r#"select u.discord_id as "discord_id!" from (
             select r.user_id, 0 as ord from matches m
             join roster_entries r on r.season_team_id in (m.team_a_id, m.team_b_id) and r.left_at is null
             where m.id = $1 and match_visible(m)
             union
             select s.user_id, 1 from matches m join division_staff s on s.division_id = m.division_id
             where m.id = $1 and match_visible(m)
           ) x join users u on u.id = x.user_id
           group by u.discord_id order by min(x.ord), u.discord_id"#,
        match_id
    )
    .fetch_all(db)
    .await?)
}

/// Fils des matchs des semaines en cours (`starts_at` ≤ now ≤ `ends_at`), saisons en cours ; pour un match libre, jusqu'à
/// la fin de la pré-saison. La pré-saison se joue aussi pendant les inscriptions.
pub async fn current_match_threads(db: &Db, now: jiff::Timestamp) -> Result<Vec<(Uuid, String)>> {
    let rows = sqlx::query!(
        r#"select m.id, m.discord_thread_id as "thread_id!"
           from matches m
           join weeks w on w.id = m.week_id
           join divisions d on d.id = m.division_id
           join seasons s on s.id = d.season_id
           where (s.status = 'running' or (m.kind = 'preseason' and s.status = 'registration')) and match_visible(m)
             and m.discord_thread_id is not null and w.starts_at <= $1
             and case when m.preseason_origin = 'free' then (select max(x.ends_at) from weeks x where x.division_id = m.division_id) else w.ends_at end >= $1
           order by m.id"#,
        crate::ts(now) as _
    )
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(|r| (r.id, r.thread_id)).collect())
}

/// Enregistre le premier message du fil (celui qui porte les boutons). Sans effet s'il est déjà connu.
pub async fn set_first_message(db: &Db, match_id: Uuid, message_id: &str) -> Result<()> {
    sqlx::query!(
        "update matches set discord_first_message_id = $2 where id = $1 and discord_first_message_id is null",
        match_id,
        message_id
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Ce que le bot doit savoir d'un match pour écrire dans son fil.
#[derive(Debug, Clone)]
pub struct MatchThread {
    pub match_id: Uuid,
    pub team_a_id: Uuid,
    pub team_b_id: Uuid,
    pub status: MatchStatus,
    pub thread_id: Option<String>,
    pub first_message_id: Option<String>,
    pub scheduled_at: Option<Ts>,
    /// Dernier message « Match fixé » et l'heure qu'il annonce.
    pub schedule_message_id: Option<String>,
    pub schedule_announced_for: Option<Ts>,
    pub week_starts_at: Ts,
    pub week_ends_at: Ts,
    /// Fuseau IANA de l'organisation.
    pub timezone: String,
    pub week_id: Uuid,
    pub map_mode: MapMode,
    /// Échéance de validation du dernier score annoncé dans le fil (#88), et son message.
    pub score_announced_for: Option<Ts>,
    pub score_message_id: Option<String>,
    /// Un capitaine peut demander un report (hors rattrapage, playoffs et pré-saison).
    pub postponable: bool,
}

pub async fn match_thread(db: &Db, match_id: Uuid) -> Result<Option<MatchThread>> {
    Ok(sqlx::query_as!(
        MatchThread,
        r#"select m.id as match_id, m.team_a_id, m.team_b_id, m.status as "status: _", m.discord_thread_id as thread_id,
                  m.discord_first_message_id as first_message_id, m.scheduled_at as "scheduled_at: Ts",
                  m.discord_schedule_message_id as schedule_message_id,
                  m.schedule_announced_for as "schedule_announced_for: Ts",
                  w.starts_at as "week_starts_at: Ts", w.ends_at as "week_ends_at: Ts", o.timezone,
                  m.week_id, w.map_mode as "map_mode: _", m.score_announced_for as "score_announced_for: Ts",
                  m.discord_score_message_id as score_message_id,
                  (w.kind <> 'catchup' and m.kind not in ('playoff', 'preseason')) as "postponable!"
           from matches m join weeks w on w.id = m.week_id join organizations o on o.id = m.organization_id
           where m.id = $1 and match_visible(m)"#,
        match_id
    )
    .fetch_optional(db)
    .await?)
}

/// Enregistre le message « Match fixé » et l'heure annoncée.
pub async fn set_schedule_message(db: &Db, match_id: Uuid, message_id: &str, announced_for: Ts) -> Result<()> {
    sqlx::query!(
        "update matches set discord_schedule_message_id = $2, schedule_announced_for = $3 where id = $1",
        match_id,
        message_id,
        announced_for as _
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Enregistre le message du score annoncé dans le fil et son échéance de validation.
pub async fn set_score_announced(db: &Db, match_id: Uuid, message_id: &str, announced_for: Ts) -> Result<()> {
    sqlx::query!(
        "update matches set discord_score_message_id = $2, score_announced_for = $3 where id = $1",
        match_id,
        message_id,
        announced_for as _
    )
    .execute(db)
    .await?;
    Ok(())
}
