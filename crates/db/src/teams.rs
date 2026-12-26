//! Équipes : création, réinscription, capitaines, roster (SPEC §5).

use base64::Engine;
use jiff::Timestamp;
use splat_core::Side;
use splat_core::preseason::eligibility;
use splat_core::roster::{LeaveBy, PlayerSeasonCtx, ROSTER_MAX, RosterPhase, SeasonTeamCtx, classify_join, classify_leave};
use splat_core::time::build_weeks;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::admin::{load_organization, load_season, lock_season_registration, season_has_schedule};
use crate::nintendo::{check_import_requirement, enqueue_teams_without_link, is_linked};
use crate::preseason::preseason_config;
use crate::preseason_placement::required_matches;
use crate::{Db, Division, Error, Result, Season, SeasonKind, SeasonStatus, Ts, ts};

/// Phase de roster d'une saison ; `None` = fermée (hors inscription ou en cours).
pub fn roster_phase(status: SeasonStatus, first_week_starts_at: Timestamp, now: Timestamp) -> Option<RosterPhase> {
    match status {
        SeasonStatus::Registration => Some(RosterPhase::Building),
        SeasonStatus::Running if now < first_week_starts_at => Some(RosterPhase::Locked),
        SeasonStatus::Running => Some(RosterPhase::InSeason),
        _ => None,
    }
}

async fn first_week_starts_at(conn: &mut PgConnection, season: &Season, timezone: &str) -> Result<Timestamp> {
    let at = sqlx::query_scalar!(
        r#"select min(w.starts_at) as "at: Ts" from weeks w join divisions d on d.id = w.division_id
           where d.season_id = $1 and d.kind = 'division' and w.index = 1"#,
        season.id
    )
    .fetch_one(&mut *conn)
    .await?;
    if let Some(at) = at {
        return Ok(at.to_jiff());
    }
    let weeks = build_weeks(season.first_monday.to_jiff(), 1, 1, timezone).map_err(|e| Error::InvalidSetting(e.to_string()))?;
    Ok(weeks[0].starts_at)
}

pub(crate) async fn season_roster_phase(conn: &mut PgConnection, season_id: Uuid, now: Timestamp) -> Result<Option<RosterPhase>> {
    let season = load_season(conn, season_id).await?;
    let tz = load_organization(conn, season.organization_id).await?.timezone;
    Ok(roster_phase(season.status, first_week_starts_at(conn, &season, &tz).await?, now))
}

pub async fn season_roster_phase_db(db: &Db, season_id: Uuid, now: Timestamp) -> Result<Option<RosterPhase>> {
    season_roster_phase(&mut *db.acquire().await?, season_id, now).await
}

async fn closes_at(conn: &mut PgConnection, season: &Season) -> Result<Option<Timestamp>> {
    let Some(c) = preseason_config(&mut *conn, season.id).await? else { return Ok(None) };
    let tz = load_organization(conn, season.organization_id).await?.timezone;
    let min = required_matches(c.rounds, c.min_matches);
    let at = eligibility::registration_closes_at(&c.first_monday, c.rounds, min, &tz)
        .map_err(|e| Error::InvalidSetting(e.to_string()))?;
    Ok(Some(at))
}

/// Fermeture automatique des inscriptions d'équipes, d'après la configuration de la pré-saison (SPEC §5). `None` : pas de
/// pré-saison, ouvertes jusqu'au démarrage de la saison. Ne concerne pas les joueurs qui rejoignent une équipe inscrite.
pub async fn registration_closes_at(db: &Db, season_id: Uuid) -> Result<Option<Timestamp>> {
    let mut conn = db.acquire().await?;
    let season = load_season(&mut conn, season_id).await?;
    closes_at(&mut conn, &season).await
}

/// Une équipe peut-elle s'inscrire ? Un lien exceptionnel passe outre la fermeture automatique, jusqu'à la génération des
/// calendriers ; il est consommé dans la transaction de l'inscription, donc rendu si elle échoue.
/// Saison déjà verrouillée ([`lock_season_registration`]).
async fn check_registration(conn: &mut PgConnection, season: &Season, link: Option<&str>, now: Timestamp) -> Result<()> {
    if season.status != SeasonStatus::Registration {
        return Err(Error::RegistrationClosed);
    }
    let Some(token) = link else {
        let closed = closes_at(conn, season).await?.is_some_and(|at| at <= now);
        return if closed { Err(Error::RegistrationClosed) } else { Ok(()) };
    };
    // Le verrou de la saison sérialise deux envois simultanés : le second ne trouve plus de lien libre.
    let claimed = sqlx::query!(
        "update registration_links set used_at = $3
         where token = $1 and season_id = $2 and used_at is null and expires_at > $3",
        token,
        season.id,
        ts(now) as _
    )
    .execute(&mut *conn)
    .await?;
    if claimed.rows_affected() == 0 || season_has_schedule(conn, season.id).await? {
        return Err(Error::InvalidRegistrationLink);
    }
    Ok(())
}

/// Lien d'inscription exceptionnel. Jamais journalisé.
#[derive(Clone)]
pub struct RegistrationLink {
    pub id: Uuid,
    pub token: String,
    pub expires_at: Ts,
    pub used_at: Option<Ts>,
}

/// Admin (rôle contrôlé par l'appelant) : lien à usage unique, valable 7 jours, pour inscrire une équipe, nouvelle ou non,
/// après la fermeture des inscriptions et avant la génération des calendriers. Renvoie le jeton.
pub async fn create_registration_link(db: &Db, season_id: Uuid, by_user_id: Uuid, now: Timestamp) -> Result<String> {
    let mut tx = db.begin().await?;
    let season = load_season(&mut tx, season_id).await?;
    if season.status != SeasonStatus::Registration {
        return Err(Error::SeasonNotEditable(season.status));
    }
    if closes_at(&mut tx, &season).await?.is_none_or(|at| now < at) {
        return Err(Error::RegistrationStillOpen);
    }
    if season_has_schedule(&mut tx, season_id).await? {
        return Err(Error::ScheduleExists);
    }
    let token = new_token();
    sqlx::query!(
        "insert into registration_links (organization_id, season_id, token, created_by, created_at, expires_at)
         values ($1, $2, $3, $4, $5, $6)",
        season.organization_id,
        season_id,
        token,
        by_user_id,
        ts(now) as _,
        ts(now + jiff::SignedDuration::from_secs(INVITE_VALIDITY_SECS)) as _
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(token)
}

/// Liens de la saison, du plus récent au plus ancien, jetons compris : réservé aux admins.
pub async fn registration_links(db: &Db, season_id: Uuid) -> Result<Vec<RegistrationLink>> {
    Ok(sqlx::query_as!(
        RegistrationLink,
        r#"select id, token, expires_at as "expires_at: _", used_at as "used_at: _" from registration_links
           where season_id = $1 order by created_at desc, id"#,
        season_id
    )
    .fetch_all(db)
    .await?)
}

/// Annule un lien pas encore utilisé (idempotent).
pub async fn cancel_registration_link(db: &Db, season_id: Uuid, link_id: Uuid) -> Result<()> {
    sqlx::query!("delete from registration_links where id = $1 and season_id = $2 and used_at is null", link_id, season_id)
        .execute(db)
        .await?;
    Ok(())
}

/// Saison (id, nom) ouverte par ce lien ; `None` s'il n'est pas ou plus utilisable.
pub async fn registration_link_season(db: &Db, token: &str, now: Timestamp) -> Result<Option<(Uuid, String)>> {
    let mut conn = db.acquire().await?;
    let season = sqlx::query!(
        "select s.id, s.name from registration_links l join seasons s on s.id = l.season_id
         where l.token = $1 and l.used_at is null and l.expires_at > $2 and s.status = 'registration'",
        token,
        ts(now) as _
    )
    .fetch_optional(&mut *conn)
    .await?;
    let Some(s) = season else { return Ok(None) };
    Ok((!season_has_schedule(&mut conn, s.id).await?).then_some((s.id, s.name)))
}

async fn has_in_game_name(conn: &mut PgConnection, user_id: Uuid, now: Timestamp) -> Result<bool> {
    Ok(sqlx::query_scalar!(
        "select exists (select 1 from in_game_names where user_id = $1 and valid_from <= $2)",
        user_id,
        ts(now) as _
    )
    .fetch_one(conn)
    .await?
        == Some(true))
}

async fn active_season_team_of(conn: &mut PgConnection, season_id: Uuid, user_id: Uuid) -> Result<Option<Uuid>> {
    Ok(sqlx::query_scalar!(
        "select season_team_id from roster_entries where season_id = $1 and user_id = $2 and left_at is null",
        season_id,
        user_id
    )
    .fetch_optional(conn)
    .await?)
}

pub async fn is_captain(conn: &mut PgConnection, user_id: Uuid, season_team_id: Uuid) -> Result<bool> {
    Ok(sqlx::query_scalar!(
        "select exists (select 1 from roster_entries where season_team_id = $1 and user_id = $2 and is_captain and left_at is null)",
        season_team_id,
        user_id
    )
    .fetch_one(conn)
    .await?
        == Some(true))
}

/// Capitaine = entrée de roster active avec `is_captain`.
pub async fn assert_captain(conn: &mut PgConnection, user_id: Uuid, season_team_id: Uuid) -> Result<()> {
    if is_captain(conn, user_id, season_team_id).await? { Ok(()) } else { Err(Error::NotCaptain) }
}

/// Côté du match dont l'utilisateur est capitaine ; `None` s'il ne l'est d'aucun.
pub async fn captain_side(conn: &mut PgConnection, user_id: Uuid, team_a_id: Uuid, team_b_id: Uuid) -> Result<Option<Side>> {
    if is_captain(conn, user_id, team_a_id).await? {
        return Ok(Some(Side::A));
    }
    if is_captain(conn, user_id, team_b_id).await? {
        return Ok(Some(Side::B));
    }
    Ok(None)
}

fn clean_name(raw: &str) -> Result<String> {
    let name = raw.trim();
    if !(2..=32).contains(&name.chars().count()) {
        return Err(Error::InvalidTeamName);
    }
    Ok(name.to_string())
}

async fn insert_entry(
    conn: &mut PgConnection,
    season: &Season,
    season_team_id: Uuid,
    user_id: Uuid,
    is_captain: bool,
    now: Timestamp,
) -> Result<()> {
    sqlx::query!(
        "insert into roster_entries (organization_id, season_id, season_team_id, user_id, is_captain, joined_at)
         values ($1, $2, $3, $4, $5, $6)",
        season.organization_id,
        season.id,
        season_team_id,
        user_id,
        is_captain,
        ts(now) as _
    )
    .execute(conn)
    .await
    // Course : le joueur a rejoint une autre équipe entre notre lecture et l'insertion.
    .map_err(|e| match e.as_database_error() {
        Some(d) if d.constraint() == Some("roster_entries_active_player") => Error::AlreadyInTeam,
        _ => e.into(),
    })?;
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CreatedTeam {
    pub team_id: Uuid,
    pub season_team_id: Uuid,
}

/// Le capitaine crée l'équipe pendant les inscriptions ; il en devient le premier membre. Si l'organisation impose
/// l'import, il doit avoir lié son compte Nintendo (`Error::ImportLinkRequired`). `link` : voir [`create_registration_link`].
pub async fn create_team_for_season(
    db: &Db,
    season_id: Uuid,
    name: &str,
    captain_user_id: Uuid,
    link: Option<&str>,
    now: Timestamp,
) -> Result<CreatedTeam> {
    let name = clean_name(name)?;
    let mut tx = db.begin().await?;
    lock_season_registration(&mut tx, season_id).await?;
    let season = load_season(&mut tx, season_id).await?;
    check_registration(&mut tx, &season, link, now).await?;
    let taken = sqlx::query_scalar!(
        "select exists (select 1 from teams where organization_id = $1 and lower(name) = lower($2))",
        season.organization_id,
        name
    )
    .fetch_one(&mut *tx)
    .await?;
    if taken == Some(true) {
        return Err(Error::TeamNameTaken(name));
    }
    if !has_in_game_name(&mut tx, captain_user_id, now).await? {
        return Err(Error::MissingInGameName);
    }
    if active_season_team_of(&mut tx, season_id, captain_user_id).await?.is_some() {
        return Err(Error::AlreadyInTeam);
    }
    let team_id = sqlx::query_scalar!(
        "insert into teams (organization_id, name) values ($1, $2) returning id",
        season.organization_id,
        name
    )
    .fetch_one(&mut *tx)
    .await?;
    let season_team_id = sqlx::query_scalar!(
        "insert into season_teams (organization_id, season_id, team_id) values ($1, $2, $3) returning id",
        season.organization_id,
        season_id,
        team_id
    )
    .fetch_one(&mut *tx)
    .await?;
    insert_entry(&mut tx, &season, season_team_id, captain_user_id, true, now).await?;
    if !check_import_requirement(&mut tx, season_team_id).await? {
        return Err(Error::ImportLinkRequired);
    }
    tx.commit().await?;
    Ok(CreatedTeam { team_id, season_team_id })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    NoInGameName,
    AlreadyInTeam,
    RosterFull,
}

/// Inscription dont repart une inscription à une saison ou à un tournoi (`target`) : la plus récente. Pour une saison, un
/// tournoi ne compte que si l'équipe n'a jamais joué de saison : son roster est propre à lui.
async fn last_season_team_id(conn: &mut PgConnection, team_id: Uuid, target: SeasonKind) -> Result<Option<Uuid>> {
    Ok(sqlx::query_scalar!(
        "select st.id from season_teams st join seasons s on s.id = st.season_id where st.team_id = $1
         order by ($2 and s.kind = 'season') desc, s.first_monday desc, st.created_at desc limit 1",
        team_id,
        target == SeasonKind::Season
    )
    .fetch_optional(conn)
    .await?)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Registration {
    pub season_team_id: Uuid,
    pub skipped: Vec<(Uuid, SkipReason)>,
}

/// Réinscription par un capitaine de la dernière saison, avec option « reprendre le roster précédent ».
/// Si l'organisation impose l'import, le roster inscrit doit compter au moins un joueur lié (`Error::ImportLinkRequired`).
/// `link` : voir [`create_registration_link`].
pub async fn register_team_for_season(
    db: &Db,
    team_id: Uuid,
    season_id: Uuid,
    by_user_id: Uuid,
    copy_previous_roster: bool,
    link: Option<&str>,
    now: Timestamp,
) -> Result<Registration> {
    let mut tx = db.begin().await?;
    lock_season_registration(&mut tx, season_id).await?;
    let season = load_season(&mut tx, season_id).await?;
    let team_org =
        sqlx::query_scalar!("select organization_id from teams where id = $1", team_id).fetch_optional(&mut *tx).await?;
    if team_org != Some(season.organization_id) {
        return Err(Error::TeamNotFound);
    }
    check_registration(&mut tx, &season, link, now).await?;
    let last_id = last_season_team_id(&mut tx, team_id, season.kind).await?.ok_or(Error::NotCaptain)?;
    assert_captain(&mut tx, by_user_id, last_id).await?;
    let already = sqlx::query_scalar!(
        "select exists (select 1 from season_teams where season_id = $1 and team_id = $2)",
        season_id,
        team_id
    )
    .fetch_one(&mut *tx)
    .await?;
    if already == Some(true) {
        return Err(Error::AlreadyRegistered);
    }
    if !has_in_game_name(&mut tx, by_user_id, now).await? {
        return Err(Error::MissingInGameName);
    }
    if active_season_team_of(&mut tx, season_id, by_user_id).await?.is_some() {
        return Err(Error::AlreadyInTeam);
    }
    let season_team_id = sqlx::query_scalar!(
        "insert into season_teams (organization_id, season_id, team_id) values ($1, $2, $3) returning id",
        season.organization_id,
        season_id,
        team_id
    )
    .fetch_one(&mut *tx)
    .await?;
    insert_entry(&mut tx, &season, season_team_id, by_user_id, true, now).await?;

    let mut skipped = vec![];
    if copy_previous_roster {
        let previous = sqlx::query!(
            "select user_id, is_captain from roster_entries where season_team_id = $1 and left_at is null and user_id <> $2
             order by joined_at",
            last_id,
            by_user_id
        )
        .fetch_all(&mut *tx)
        .await?;
        let mut size = 1;
        for e in previous {
            if !has_in_game_name(&mut tx, e.user_id, now).await? {
                skipped.push((e.user_id, SkipReason::NoInGameName));
            } else if active_season_team_of(&mut tx, season_id, e.user_id).await?.is_some() {
                skipped.push((e.user_id, SkipReason::AlreadyInTeam));
            } else if size >= ROSTER_MAX {
                skipped.push((e.user_id, SkipReason::RosterFull));
            } else {
                insert_entry(&mut tx, &season, season_team_id, e.user_id, e.is_captain, now).await?;
                size += 1;
            }
        }
    }
    if !check_import_requirement(&mut tx, season_team_id).await? {
        return Err(Error::ImportLinkRequired);
    }
    tx.commit().await?;
    Ok(Registration { season_team_id, skipped })
}

/// Promeut ou retire un capitaine ; le dernier capitaine ne peut pas être retiré.
pub async fn set_captain(db: &Db, season_team_id: Uuid, target_user_id: Uuid, captain: bool, by_user_id: Uuid) -> Result<()> {
    let mut tx = db.begin().await?;
    assert_captain(&mut tx, by_user_id, season_team_id).await?;
    let active = sqlx::query!(
        "select id, user_id, is_captain from roster_entries where season_team_id = $1 and left_at is null",
        season_team_id
    )
    .fetch_all(&mut *tx)
    .await?;
    let target = active.iter().find(|e| e.user_id == target_user_id).ok_or(Error::NotAMember)?;
    if !captain && target.is_captain && active.iter().filter(|e| e.is_captain).count() <= 1 {
        return Err(Error::LastCaptain);
    }
    sqlx::query!("update roster_entries set is_captain = $2 where id = $1", target.id, captain).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

#[derive(Debug, Clone)]
pub struct RosterMember {
    pub user_id: Uuid,
    pub discord_username: String,
    pub is_captain: bool,
    pub joined_at: Ts,
    pub in_game_name: Option<String>,
}

#[derive(Debug, Clone)]
pub struct TeamRoster {
    pub team_id: Uuid,
    pub team_name: String,
    pub season: Season,
    pub division: Option<Division>,
    pub members: Vec<RosterMember>,
}

pub async fn team_roster(db: &Db, season_team_id: Uuid) -> Result<TeamRoster> {
    let mut conn = db.acquire().await?;
    let head = sqlx::query!(
        "select st.season_id, st.division_id, t.id as team_id, t.name from season_teams st join teams t on t.id = st.team_id
         where st.id = $1",
        season_team_id
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(Error::TeamNotFound)?;
    let season = load_season(&mut conn, head.season_id).await?;
    let division = match head.division_id {
        Some(d) => Some(crate::admin::load_division(&mut conn, d).await?),
        None => None,
    };
    // Pseudo courant = le plus récent déclaré (même logique que l'historique).
    let members = sqlx::query_as!(
        RosterMember,
        r#"select u.id as user_id, u.discord_username, re.is_captain, re.joined_at as "joined_at: _",
                  (select n.name from in_game_names n where n.user_id = u.id
                   order by n.valid_from desc, n.created_at desc limit 1) as in_game_name
           from roster_entries re join users u on u.id = re.user_id
           where re.season_team_id = $1 and re.left_at is null order by re.joined_at"#,
        season_team_id
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(TeamRoster { team_id: head.team_id, team_name: head.name, season, division, members })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MyTeam {
    pub team_id: Uuid,
    pub team_name: String,
    pub season_id: Uuid,
    pub season_name: String,
    pub season_kind: SeasonKind,
    pub season_status: SeasonStatus,
    pub season_team_id: Uuid,
    pub is_captain: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReregistrableTeam {
    pub team_id: Uuid,
    pub team_name: String,
    pub last_season_id: Uuid,
    pub last_season_team_id: Uuid,
}

/// Équipes du joueur dans les saisons ouvertes/en cours de l'organisation, plus les équipes dont il était capitaine
/// à leur dernière saison (réinscriptibles). Une équipe engagée dans une saison reste inscriptible à un tournoi, et
/// inversement.
pub async fn my_teams(db: &Db, user_id: Uuid, organization_id: Uuid) -> Result<(Vec<MyTeam>, Vec<ReregistrableTeam>)> {
    let mut conn = db.acquire().await?;
    let current = sqlx::query_as!(
        MyTeam,
        r#"select t.id as team_id, t.name as team_name, s.id as season_id, s.name as season_name,
                  s.kind as "season_kind: _", s.status as "season_status: _", st.id as season_team_id, re.is_captain
           from roster_entries re join season_teams st on st.id = re.season_team_id
           join teams t on t.id = st.team_id join seasons s on s.id = st.season_id
           where re.user_id = $1 and re.left_at is null and s.organization_id = $2
             and s.status in ('registration', 'running')
           order by s.first_monday desc, t.name"#,
        user_id,
        organization_id
    )
    .fetch_all(&mut *conn)
    .await?;
    let captained = sqlx::query_scalar!(
        "select distinct st.team_id from roster_entries re join season_teams st on st.id = re.season_team_id
         where re.user_id = $1 and re.is_captain and re.left_at is null and st.organization_id = $2",
        user_id,
        organization_id
    )
    .fetch_all(&mut *conn)
    .await?;
    let open = sqlx::query!(
        r#"select id, kind as "kind: SeasonKind" from seasons where organization_id = $1 and status = 'registration'"#,
        organization_id
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut reregistrable = vec![];
    for team_id in captained {
        let entries: Vec<&MyTeam> = current.iter().filter(|c| c.team_id == team_id).collect();
        let in_season = entries.iter().any(|e| e.season_kind == SeasonKind::Season);
        let offered = |kind| open.iter().any(|o: &_| o.kind == kind && !entries.iter().any(|e| e.season_id == o.id));
        // Déjà inscrite dans une saison ouverte/en cours : pas réinscriptible à une autre saison.
        let season = entries.is_empty() || (!in_season && offered(SeasonKind::Season));
        let mut last_id = None;
        for (kind, possible) in [(SeasonKind::Season, season), (SeasonKind::Tournament, offered(SeasonKind::Tournament))] {
            if last_id.is_none()
                && possible
                && let Some(id) = last_season_team_id(&mut conn, team_id, kind).await?
                && is_captain(&mut conn, user_id, id).await?
            {
                last_id = Some(id);
            }
        }
        let Some(last_id) = last_id else { continue };
        let last = sqlx::query!(
            "select st.season_id, t.name from season_teams st join teams t on t.id = st.team_id where st.id = $1",
            last_id
        )
        .fetch_one(&mut *conn)
        .await?;
        reregistrable.push(ReregistrableTeam {
            team_id,
            team_name: last.name,
            last_season_id: last.season_id,
            last_season_team_id: last_id,
        });
    }
    reregistrable.sort_by(|a, b| a.team_name.cmp(&b.team_name));
    Ok((current, reregistrable))
}

const INVITE_VALIDITY_SECS: i64 = 7 * 24 * 3600;

pub(crate) async fn roster_size(conn: &mut PgConnection, season_team_id: Uuid) -> Result<i64> {
    Ok(sqlx::query_scalar!(
        r#"select count(*) as "n!" from roster_entries where season_team_id = $1 and left_at is null"#,
        season_team_id
    )
    .fetch_one(conn)
    .await?)
}

async fn season_of_team(conn: &mut PgConnection, season_team_id: Uuid) -> Result<Uuid> {
    sqlx::query_scalar!("select season_id from season_teams where id = $1", season_team_id)
        .fetch_optional(conn)
        .await?
        .ok_or(Error::TeamNotFound)
}

/// Verrouille les inscriptions en ordre d'id croissant (pas de deadlock entre transactions concurrentes).
pub(crate) async fn lock_season_teams(conn: &mut PgConnection, ids: &[Uuid]) -> Result<()> {
    sqlx::query!("select id from season_teams where id = any($1) order by id for update", ids).fetch_all(conn).await?;
    Ok(())
}

/// 32 octets aléatoires (2 UUID v4, CSPRNG du système) en base64url.
fn new_token() -> String {
    let bytes = [*Uuid::new_v4().as_bytes(), *Uuid::new_v4().as_bytes()].concat();
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// Capitaine : crée un lien d'invitation valable 7 jours ; les précédents restent valides.
pub async fn create_invite(db: &Db, season_team_id: Uuid, by_user_id: Uuid, now: Timestamp) -> Result<(String, Timestamp)> {
    let mut tx = db.begin().await?;
    assert_captain(&mut tx, by_user_id, season_team_id).await?;
    let season_id = season_of_team(&mut tx, season_team_id).await?;
    if !matches!(season_roster_phase(&mut tx, season_id, now).await?, Some(RosterPhase::Building | RosterPhase::Locked)) {
        return Err(Error::RegistrationClosed);
    }
    let token = new_token();
    let expires_at = now + jiff::SignedDuration::from_secs(INVITE_VALIDITY_SECS);
    sqlx::query!(
        "insert into team_invites (organization_id, season_team_id, token, expires_at)
         select organization_id, id, $2, $3 from season_teams where id = $1",
        season_team_id,
        token,
        ts(expires_at) as _
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok((token, expires_at))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InviteInfo {
    pub team: String,
    pub season: String,
    pub roster_size: i64,
    pub expired: bool,
}

pub async fn invite_info(db: &Db, token: &str, now: Timestamp) -> Result<Option<InviteInfo>> {
    let mut conn = db.acquire().await?;
    let Some(i) = sqlx::query!(
        r#"select i.season_team_id, i.expires_at as "expires_at: Ts", t.name as team, s.name as season
           from team_invites i join season_teams st on st.id = i.season_team_id
           join teams t on t.id = st.team_id join seasons s on s.id = st.season_id where i.token = $1"#,
        token
    )
    .fetch_optional(&mut *conn)
    .await?
    else {
        return Ok(None);
    };
    let roster_size = roster_size(&mut conn, i.season_team_id).await?;
    Ok(Some(InviteInfo { team: i.team, season: i.season, roster_size, expired: i.expires_at.to_jiff() <= now }))
}

/// Le joueur rejoint l'équipe via un jeton ; s'il était actif ailleurs dans la saison, son entrée précédente est close.
pub async fn accept_invite(db: &Db, token: &str, user_id: Uuid, now: Timestamp) -> Result<()> {
    let mut tx = db.begin().await?;
    let invite =
        sqlx::query!(r#"select season_team_id, expires_at as "expires_at: Ts" from team_invites where token = $1"#, token)
            .fetch_optional(&mut *tx)
            .await?
            .filter(|i| i.expires_at.to_jiff() > now)
            .ok_or(Error::InvalidInvite)?;
    if !has_in_game_name(&mut tx, user_id, now).await? {
        return Err(Error::MissingInGameName);
    }
    let season_id = season_of_team(&mut tx, invite.season_team_id).await?;
    let phase = match season_roster_phase(&mut tx, season_id, now).await? {
        Some(RosterPhase::InSeason) => return Err(Error::UseRosterMove),
        Some(p) => p,
        None => return Err(Error::RegistrationClosed),
    };
    let season = load_season(&mut tx, season_id).await?;
    let previous = active_season_team_of(&mut tx, season_id, user_id).await?;
    lock_season_teams(&mut tx, &[invite.season_team_id].into_iter().chain(previous).collect::<Vec<_>>()).await?;
    // Pas de division / quotas avant la semaine 1 : rangs et compteurs sans effet.
    let target = SeasonTeamCtx {
        season_team_id: invite.season_team_id,
        division_rank: 0,
        roster_size: roster_size(&mut tx, invite.season_team_id).await?,
        adds_used: 0,
        transfers_in_used: 0,
    };
    let player = match previous {
        Some(id) => {
            PlayerSeasonCtx::Active { season_team_id: id, division_rank: 0, roster_size: roster_size(&mut tx, id).await? }
        }
        None => PlayerSeasonCtx::None,
    };
    classify_join(&player, &target, phase, false)?;
    if let Some(id) = previous {
        check_not_last_captain(&mut tx, id, user_id).await?;
    }
    if previous.is_some() {
        sqlx::query!(
            "update roster_entries set left_at = $3 where season_id = $1 and user_id = $2 and left_at is null",
            season_id,
            user_id,
            ts(now) as _
        )
        .execute(&mut *tx)
        .await?;
    }
    insert_entry(&mut tx, &season, invite.season_team_id, user_id, false, now).await?;
    tx.commit().await?;
    Ok(())
}

/// Un capitaine ne quitte pas une équipe qui garderait des membres sans capitaine.
async fn check_not_last_captain(conn: &mut PgConnection, season_team_id: Uuid, user_id: Uuid) -> Result<()> {
    let blocked = sqlx::query_scalar!(
        r#"select coalesce(bool_or(user_id = $2 and is_captain), false) and count(*) > 1 and count(*) filter (where is_captain) = 1
           as "blocked!" from roster_entries where season_team_id = $1 and left_at is null"#,
        season_team_id,
        user_id
    )
    .fetch_one(conn)
    .await?;
    if blocked { Err(Error::LastCaptain) } else { Ok(()) }
}

/// Le joueur quitte son équipe (avant la semaine 1).
pub async fn leave_team(db: &Db, season_team_id: Uuid, user_id: Uuid, now: Timestamp) -> Result<()> {
    let mut tx = db.begin().await?;
    depart(&mut tx, season_team_id, user_id, now).await?;
    tx.commit().await?;
    Ok(())
}

/// Un capitaine retire un membre (avant la semaine 1).
pub async fn remove_member(db: &Db, season_team_id: Uuid, target_user_id: Uuid, by_user_id: Uuid, now: Timestamp) -> Result<()> {
    let mut tx = db.begin().await?;
    assert_captain(&mut tx, by_user_id, season_team_id).await?;
    depart(&mut tx, season_team_id, target_user_id, now).await?;
    tx.commit().await?;
    Ok(())
}

async fn depart(conn: &mut PgConnection, season_team_id: Uuid, user_id: Uuid, now: Timestamp) -> Result<()> {
    let season_id = season_of_team(conn, season_team_id).await?;
    let phase = match season_roster_phase(conn, season_id, now).await? {
        Some(RosterPhase::InSeason) => return Err(Error::UseRosterMove),
        Some(p) => p,
        None => return Err(Error::RegistrationClosed),
    };
    lock_season_teams(conn, &[season_team_id]).await?;
    let active = sqlx::query!(
        "select id, user_id, is_captain from roster_entries where season_team_id = $1 and left_at is null",
        season_team_id
    )
    .fetch_all(&mut *conn)
    .await?;
    let entry = active.iter().find(|e| e.user_id == user_id).ok_or(Error::NotAMember)?;
    check_not_last_captain(conn, season_team_id, user_id).await?;
    classify_leave(active.len() as i64, phase, LeaveBy::Member)?;
    sqlx::query!("update roster_entries set left_at = $2 where id = $1", entry.id, ts(now) as _).execute(&mut *conn).await?;
    if is_linked(conn, user_id).await? {
        enqueue_teams_without_link(conn, &[season_team_id]).await?;
    }
    Ok(())
}
