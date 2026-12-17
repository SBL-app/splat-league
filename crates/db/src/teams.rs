//! Équipes : création, réinscription, capitaines, roster (SPEC §5).

use jiff::Timestamp;
use splat_core::Side;
use splat_core::roster::{ROSTER_MAX, RosterPhase};
use splat_core::time::build_season_weeks;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::admin::{load_organization, load_season};
use crate::{Db, Division, Error, Result, Season, SeasonStatus, Ts, ts};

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
           where d.season_id = $1 and w.index = 1"#,
        season.id
    )
    .fetch_one(&mut *conn)
    .await?;
    if let Some(at) = at {
        return Ok(at.to_jiff());
    }
    let weeks =
        build_season_weeks(&season.first_monday_str(), 1, 1, timezone).map_err(|e| Error::InvalidSetting(e.to_string()))?;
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

pub(crate) async fn is_captain(conn: &mut PgConnection, user_id: Uuid, season_team_id: Uuid) -> Result<bool> {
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
pub(crate) async fn assert_captain(conn: &mut PgConnection, user_id: Uuid, season_team_id: Uuid) -> Result<()> {
    if is_captain(conn, user_id, season_team_id).await? { Ok(()) } else { Err(Error::NotCaptain) }
}

/// Côté du match dont l'utilisateur est capitaine ; `None` s'il ne l'est d'aucun.
pub async fn captain_side(db: &Db, user_id: Uuid, team_a_id: Uuid, team_b_id: Uuid) -> Result<Option<Side>> {
    let mut conn = db.acquire().await?;
    if is_captain(&mut conn, user_id, team_a_id).await? {
        return Ok(Some(Side::A));
    }
    if is_captain(&mut conn, user_id, team_b_id).await? {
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
    .await?;
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CreatedTeam {
    pub team_id: Uuid,
    pub season_team_id: Uuid,
}

/// Le capitaine crée l'équipe pendant les inscriptions ; il en devient le premier membre.
pub async fn create_team_for_season(
    db: &Db,
    season_id: Uuid,
    name: &str,
    captain_user_id: Uuid,
    now: Timestamp,
) -> Result<CreatedTeam> {
    let name = clean_name(name)?;
    let mut tx = db.begin().await?;
    let season = load_season(&mut tx, season_id).await?;
    if season_roster_phase(&mut tx, season_id, now).await? != Some(RosterPhase::Building) {
        return Err(Error::RegistrationClosed);
    }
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
    tx.commit().await?;
    Ok(CreatedTeam { team_id, season_team_id })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    NoInGameName,
    AlreadyInTeam,
    RosterFull,
}

async fn last_season_team_id(conn: &mut PgConnection, team_id: Uuid) -> Result<Option<Uuid>> {
    Ok(sqlx::query_scalar!(
        "select st.id from season_teams st join seasons s on s.id = st.season_id where st.team_id = $1
         order by s.first_monday desc, st.created_at desc limit 1",
        team_id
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
pub async fn register_team_for_season(
    db: &Db,
    team_id: Uuid,
    season_id: Uuid,
    by_user_id: Uuid,
    copy_previous_roster: bool,
    now: Timestamp,
) -> Result<Registration> {
    let mut tx = db.begin().await?;
    let season = load_season(&mut tx, season_id).await?;
    let team_org =
        sqlx::query_scalar!("select organization_id from teams where id = $1", team_id).fetch_optional(&mut *tx).await?;
    if team_org != Some(season.organization_id) {
        return Err(Error::TeamNotFound);
    }
    if season_roster_phase(&mut tx, season_id, now).await? != Some(RosterPhase::Building) {
        return Err(Error::RegistrationClosed);
    }
    let last_id = last_season_team_id(&mut tx, team_id).await?.ok_or(Error::NotCaptain)?;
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
/// à leur dernière saison (réinscriptibles).
pub async fn my_teams(db: &Db, user_id: Uuid, organization_id: Uuid) -> Result<(Vec<MyTeam>, Vec<ReregistrableTeam>)> {
    let mut conn = db.acquire().await?;
    let current = sqlx::query_as!(
        MyTeam,
        r#"select t.id as team_id, t.name as team_name, s.id as season_id, s.name as season_name,
                  s.status as "season_status: _", st.id as season_team_id, re.is_captain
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
    let mut reregistrable = vec![];
    for team_id in captained {
        // Déjà inscrite dans une saison ouverte/en cours : pas réinscriptible.
        if current.iter().any(|c| c.team_id == team_id) {
            continue;
        }
        let Some(last_id) = last_season_team_id(&mut conn, team_id).await? else { continue };
        if !is_captain(&mut conn, user_id, last_id).await? {
            continue;
        }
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
