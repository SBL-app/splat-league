//! Matchs libres de pré-saison (SPEC §16, #226) : un capitaine défie une équipe, un capitaine adverse accepte ou refuse.
//!
//! L'acceptation crée le match (`preseason_origin = 'free'`) dans la semaine de pré-saison en cours, dont il garde les
//! cartes ; son échéance est la fin de la pré-saison. Verrous : la saison (`for no key update`, compatible avec les
//! clés étrangères des mouvements de roster), le conteneur de pré-saison (idem), puis les deux inscriptions en ordre d'id.

use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use splat_core::roster::ROSTER_MIN;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::admin::load_organization;
use crate::bot_events::enqueue_bot_event;
use crate::teams::{assert_captain, lock_season_teams, roster_size};
use crate::week_config::week_config_on;
use crate::{ChallengeStatus, Db, Error, MatchStatus, Result, Ts, ts};

/// Contre le harcèlement par message privé : après un refus, l'équipe refusée attend ce délai avant de redéfier la même
/// adversaire ; un défi relancé dans ce délai après une annulation ne renvoie pas de message (voir [`ChallengeNotice`]).
const QUIET_PERIOD: SignedDuration = SignedDuration::from_hours(24);

/// Semaine de pré-saison en cours et fin de la pré-saison.
struct Current {
    division_id: Uuid,
    week_id: Uuid,
    ends_at: Ts,
}

/// `None` : pas de pré-saison en cours (ni commencée, ni finie, ou saison en brouillon ou terminée).
async fn current_week(conn: &mut PgConnection, season_id: Uuid, now: Timestamp) -> Result<Option<Current>> {
    let current = sqlx::query_as!(
        Current,
        r#"select w.division_id, w.id as week_id,
                  (select max(x.ends_at) from weeks x where x.division_id = w.division_id) as "ends_at!: Ts"
           from weeks w join divisions d on d.id = w.division_id join seasons s on s.id = d.season_id
           where s.id = $1 and s.status in ('registration', 'running') and d.kind = 'preseason' and w.starts_at <= $2
           order by w.starts_at desc limit 1"#,
        season_id,
        ts(now) as _
    )
    .fetch_optional(conn)
    .await?;
    Ok(current.filter(|c| now <= c.ends_at.to_jiff()))
}

/// Règles communes au défi et à son acceptation : deux équipes différentes de la même saison (et organisation),
/// pré-saison en cours, `ROSTER_MIN` joueurs des deux côtés. Pose les verrous.
async fn check_teams(conn: &mut PgConnection, challenger: Uuid, challenged: Uuid, now: Timestamp) -> Result<(Uuid, Current)> {
    if challenger == challenged {
        return Err(Error::SelfChallenge);
    }
    let teams = sqlx::query!(
        "select st.season_id, st.organization_id, st.id, t.name from season_teams st join teams t on t.id = st.team_id
         where st.id in ($1, $2) order by st.id",
        challenger,
        challenged
    )
    .fetch_all(&mut *conn)
    .await?;
    let [a, b] = teams.as_slice() else { return Err(Error::TeamNotFound) };
    if (a.season_id, a.organization_id) != (b.season_id, b.organization_id) {
        return Err(Error::ChallengeOtherSeason);
    }
    sqlx::query!("select id from seasons where id = $1 for no key update", a.season_id).fetch_one(&mut *conn).await?;
    let current = current_week(conn, a.season_id, now).await?.ok_or(Error::PreseasonNotInProgress)?;
    sqlx::query!("select id from divisions where id = $1 for no key update", current.division_id).fetch_one(&mut *conn).await?;
    lock_season_teams(conn, &[a.id, b.id]).await?;
    for t in [a, b] {
        if roster_size(conn, t.id).await? < ROSTER_MIN {
            return Err(Error::ChallengeRosterTooSmall(t.name.clone()));
        }
    }
    Ok((a.organization_id, current))
}

/// Un capitaine de `challenger` défie `challenged`. Refusé pendant [`QUIET_PERIOD`] après un refus de `challenged`
/// (qui peut, elle, défier). Enfile `challenge.created` `{challenge_id}`.
pub async fn create_challenge(db: &Db, challenger: Uuid, challenged: Uuid, by_user_id: Uuid, now: Timestamp) -> Result<Uuid> {
    let mut tx = db.begin().await?;
    assert_captain(&mut tx, by_user_id, challenger).await?;
    let (org, _) = check_teams(&mut tx, challenger, challenged, now).await?;
    let declined_at = sqlx::query_scalar!(
        r#"select max(decided_at) as "at: Ts" from preseason_challenges
           where challenger_id = $1 and challenged_id = $2 and status = 'declined' and decided_at > $3"#,
        challenger,
        challenged,
        ts(now - QUIET_PERIOD) as _
    )
    .fetch_one(&mut *tx)
    .await?;
    if let Some(at) = declined_at {
        let tz = TimeZone::get(&load_organization(&mut tx, org).await?.timezone).unwrap_or(TimeZone::UTC);
        let until = (at.to_jiff() + QUIET_PERIOD).to_zoned_datetime(tz);
        return Err(Error::ChallengeCooldown(format!(
            "{:02}/{:02} à {:02}:{:02}",
            until.day(),
            until.month(),
            until.hour(),
            until.minute()
        )));
    }
    let id = sqlx::query_scalar!(
        "insert into preseason_challenges (organization_id, challenger_id, challenged_id, created_by, created_at)
         values ($1, $2, $3, $4, $5) returning id",
        org,
        challenger,
        challenged,
        by_user_id,
        ts(now) as _
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| match e.as_database_error() {
        Some(d) if d.constraint() == Some("preseason_challenges_pending_pair") => Error::ChallengeExists,
        _ => e.into(),
    })?;
    enqueue_bot_event(&mut tx, org, "challenge.created", &serde_json::json!({ "challenge_id": id })).await?;
    tx.commit().await?;
    Ok(id)
}

/// (équipe qui défie, équipe défiée) : elles ne changent jamais, seul le statut change.
async fn challenge_teams(conn: &mut PgConnection, id: Uuid) -> Result<(Uuid, Uuid)> {
    let c = sqlx::query!("select challenger_id, challenged_id from preseason_challenges where id = $1", id)
        .fetch_optional(conn)
        .await?
        .ok_or(Error::ChallengeNotFound)?;
    Ok((c.challenger_id, c.challenged_id))
}

/// `season_team_id` est l'une des deux équipes du défi (faux aussi pour un défi inconnu).
pub async fn challenge_involves(db: &Db, id: Uuid, season_team_id: Uuid) -> Result<bool> {
    match challenge_teams(&mut *db.acquire().await?, id).await {
        Ok((a, b)) => Ok(season_team_id == a || season_team_id == b),
        Err(Error::ChallengeNotFound) => Ok(false),
        Err(e) => Err(e),
    }
}

/// Tranche un défi en attente. La garde sur le statut rend l'opération atomique : le second de deux clics simultanés
/// attend le premier, puis ne trouve plus de défi en attente.
async fn decide(conn: &mut PgConnection, id: Uuid, status: ChallengeStatus, now: Timestamp) -> Result<()> {
    let done = sqlx::query!(
        "update preseason_challenges set status = $2, decided_at = $3 where id = $1 and status = 'pending'",
        id,
        status as ChallengeStatus,
        ts(now) as _
    )
    .execute(conn)
    .await?;
    if done.rows_affected() == 0 { Err(Error::ChallengeNotPending) } else { Ok(()) }
}

/// Un capitaine de l'équipe qui a lancé le défi le retire.
pub async fn cancel_challenge(db: &Db, id: Uuid, by_user_id: Uuid, now: Timestamp) -> Result<()> {
    let mut tx = db.begin().await?;
    let (challenger, _) = challenge_teams(&mut tx, id).await?;
    assert_captain(&mut tx, by_user_id, challenger).await?;
    decide(&mut tx, id, ChallengeStatus::Cancelled, now).await?;
    tx.commit().await?;
    Ok(())
}

/// Un capitaine de l'équipe défiée refuse.
pub async fn decline_challenge(db: &Db, id: Uuid, by_user_id: Uuid, now: Timestamp) -> Result<()> {
    let mut tx = db.begin().await?;
    let (_, challenged) = challenge_teams(&mut tx, id).await?;
    assert_captain(&mut tx, by_user_id, challenged).await?;
    decide(&mut tx, id, ChallengeStatus::Declined, now).await?;
    tx.commit().await?;
    Ok(())
}

/// Un capitaine de l'équipe défiée accepte : le match est créé dans la même transaction. Renvoie son id.
/// Des cartes pas encore définies ne bloquent rien : elles s'appliqueront au match dès que la semaine les aura.
/// Enfile `challenge.accepted` `{match_id}`.
pub async fn accept_challenge(db: &Db, id: Uuid, by_user_id: Uuid, now: Timestamp) -> Result<Uuid> {
    let mut tx = db.begin().await?;
    let (challenger, challenged) = challenge_teams(&mut tx, id).await?;
    assert_captain(&mut tx, by_user_id, challenged).await?;
    let (org, current) = check_teams(&mut tx, challenger, challenged, now).await?;
    decide(&mut tx, id, ChallengeStatus::Accepted, now).await?;
    let match_id = sqlx::query_scalar!(
        "insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id, kind, preseason_origin)
         values ($1, $2, $3, $3, $4, $5, 'preseason', 'free') returning id",
        org,
        current.division_id,
        current.week_id,
        challenger,
        challenged
    )
    .fetch_one(&mut *tx)
    .await?;
    enqueue_bot_event(&mut tx, org, "challenge.accepted", &serde_json::json!({ "match_id": match_id })).await?;
    tx.commit().await?;
    Ok(match_id)
}

#[derive(Debug, Clone)]
pub struct PendingChallenge {
    pub id: Uuid,
    /// Lancé par l'équipe (sinon : reçu).
    pub sent: bool,
    pub opponent: String,
}

#[derive(Debug, Clone)]
pub struct FreeMatch {
    pub id: Uuid,
    pub opponent: String,
    pub status: MatchStatus,
    pub scheduled_at: Option<Ts>,
}

#[derive(Debug, Clone)]
pub struct Opponent {
    pub season_team_id: Uuid,
    pub name: String,
}

/// Matchs libres d'une équipe pendant la pré-saison. Rien de réservé au staff (seeding, Elo, brouillons, intentions).
#[derive(Debug, Clone)]
pub struct TeamChallenges {
    /// Échéance des matchs libres.
    pub ends_at: Ts,
    /// Cartes de la semaine en cours définies.
    pub maps_ready: bool,
    /// L'équipe a assez de joueurs pour défier et accepter.
    pub roster_ok: bool,
    /// Du plus récent au plus ancien.
    pub pending: Vec<PendingChallenge>,
    /// Du plus récent au plus ancien.
    pub matches: Vec<FreeMatch>,
    /// Équipes qu'elle peut défier (roster suffisant, aucun défi en attente entre elles), par ordre alphabétique.
    pub opponents: Vec<Opponent>,
}

/// `None` hors pré-saison.
pub async fn team_challenges(db: &Db, season_team_id: Uuid, now: Timestamp) -> Result<Option<TeamChallenges>> {
    let mut conn = db.acquire().await?;
    let season_id = sqlx::query_scalar!("select season_id from season_teams where id = $1", season_team_id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or(Error::TeamNotFound)?;
    let Some(current) = current_week(&mut conn, season_id, now).await? else { return Ok(None) };
    let pending = sqlx::query_as!(
        PendingChallenge,
        r#"select c.id, c.challenger_id = $1 as "sent!", t.name as opponent
           from preseason_challenges c
           join season_teams o on o.id in (c.challenger_id, c.challenged_id) and o.id <> $1
           join teams t on t.id = o.team_id
           where c.status = 'pending' and $1 in (c.challenger_id, c.challenged_id)
           order by c.created_at desc, c.id"#,
        season_team_id
    )
    .fetch_all(&mut *conn)
    .await?;
    let matches = sqlx::query_as!(
        FreeMatch,
        r#"select m.id, t.name as opponent, m.status as "status: _", m.scheduled_at as "scheduled_at: Ts"
           from matches m
           join season_teams o on o.id in (m.team_a_id, m.team_b_id) and o.id <> $1
           join teams t on t.id = o.team_id
           where m.preseason_origin = 'free' and $1 in (m.team_a_id, m.team_b_id)
           order by m.created_at desc, m.id"#,
        season_team_id
    )
    .fetch_all(&mut *conn)
    .await?;
    let opponents = sqlx::query_as!(
        Opponent,
        "select st.id as season_team_id, t.name from season_teams st join teams t on t.id = st.team_id
         where st.season_id = $1 and st.id <> $2
           and (select count(*) from roster_entries re where re.season_team_id = st.id and re.left_at is null) >= $3
           and not exists (select 1 from preseason_challenges c where c.status = 'pending'
                           and ((c.challenger_id = st.id and c.challenged_id = $2) or (c.challenger_id = $2 and c.challenged_id = st.id)))
         order by lower(t.name), t.name",
        season_id,
        season_team_id,
        ROSTER_MIN
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(Some(TeamChallenges {
        ends_at: current.ends_at,
        maps_ready: week_config_on(&mut conn, current.week_id).await?.is_some(),
        roster_ok: roster_size(&mut conn, season_team_id).await? >= ROSTER_MIN,
        pending,
        matches,
        opponents,
    }))
}

/// Défi reçu par une équipe dont l'utilisateur est capitaine.
#[derive(Debug, Clone)]
pub struct ReceivedChallenge {
    pub season_team_id: Uuid,
    pub challenger: String,
}

/// Défis qui attendent la réponse de l'utilisateur, tant que la pré-saison dure.
pub async fn challenges_for_user(db: &Db, user_id: Uuid, now: Timestamp) -> Result<Vec<ReceivedChallenge>> {
    Ok(sqlx::query_as!(
        ReceivedChallenge,
        "select c.challenged_id as season_team_id, t.name as challenger
         from preseason_challenges c
         join roster_entries me on me.season_team_id = c.challenged_id and me.user_id = $1 and me.is_captain and me.left_at is null
         join season_teams st on st.id = c.challenger_id join teams t on t.id = st.team_id
         join seasons s on s.id = st.season_id and s.status in ('registration', 'running')
         where c.status = 'pending'
           and exists (select 1 from weeks w join divisions d on d.id = w.division_id
                       where d.season_id = s.id and d.kind = 'preseason' and w.ends_at >= $2)
         order by c.created_at, c.id",
        user_id,
        ts(now) as _
    )
    .fetch_all(db)
    .await?)
}

/// Défi à annoncer aux capitaines de l'équipe défiée.
#[derive(Debug, Clone)]
pub struct ChallengeNotice {
    pub status: ChallengeStatus,
    pub challenger: String,
    pub challenged: String,
    pub challenged_id: Uuid,
    /// Un message privé est réellement parti (`bot_events.discord_message_id`) pour un défi annulé de la même équipe vers
    /// la même adversaire, créé moins de [`QUIET_PERIOD`] avant celui-ci.
    pub already_notified: bool,
}

pub async fn challenge_notice(db: &Db, id: Uuid) -> Result<Option<ChallengeNotice>> {
    Ok(sqlx::query_as!(
        ChallengeNotice,
        r#"select c.status as "status: _", ta.name as challenger, tb.name as challenged, c.challenged_id,
                  exists (select 1 from preseason_challenges p
                          join bot_events e on e.kind = 'challenge.created' and e.payload->>'challenge_id' = p.id::text
                          where p.challenger_id = c.challenger_id and p.challenged_id = c.challenged_id and p.id <> c.id
                            and p.status = 'cancelled' and e.discord_message_id is not null
                            and p.created_at > c.created_at - make_interval(secs => $2)) as "already_notified!"
           from preseason_challenges c
           join season_teams sa on sa.id = c.challenger_id join teams ta on ta.id = sa.team_id
           join season_teams sb on sb.id = c.challenged_id join teams tb on tb.id = sb.team_id
           where c.id = $1"#,
        id,
        QUIET_PERIOD.as_secs_f64()
    )
    .fetch_optional(db)
    .await?)
}

/// Ce qu'il faut au bot pour ouvrir le fil d'un match libre.
#[derive(Debug, Clone)]
pub struct FreeMatchNotice {
    pub division_id: Uuid,
    pub week_id: Uuid,
    pub weekly_channel_id: Option<String>,
    pub team_a: String,
    pub team_b: String,
    pub status: MatchStatus,
    pub thread_id: Option<String>,
    pub first_message_id: Option<String>,
    /// Fin de la pré-saison.
    pub ends_at: Ts,
    /// Fuseau IANA de l'organisation.
    pub timezone: String,
}

pub async fn free_match_notice(db: &Db, match_id: Uuid) -> Result<Option<FreeMatchNotice>> {
    Ok(sqlx::query_as!(
        FreeMatchNotice,
        r#"select m.division_id, m.week_id, d.weekly_channel_id, ta.name as team_a, tb.name as team_b, m.status as "status: _",
                  m.discord_thread_id as thread_id, m.discord_first_message_id as first_message_id,
                  (select max(x.ends_at) from weeks x where x.division_id = m.division_id) as "ends_at!: Ts", o.timezone
           from matches m
           join divisions d on d.id = m.division_id
           join organizations o on o.id = m.organization_id
           join season_teams sa on sa.id = m.team_a_id join teams ta on ta.id = sa.team_id
           join season_teams sb on sb.id = m.team_b_id join teams tb on tb.id = sb.team_id
           where m.id = $1 and m.preseason_origin = 'free'"#,
        match_id
    )
    .fetch_optional(db)
    .await?)
}
