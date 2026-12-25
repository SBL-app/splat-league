//! Administration : organisation, ligues, saisons, divisions, référents.

use std::collections::{BTreeMap, HashMap, HashSet};

use splat_core::playoffs::PlayoffConfig;
use splat_core::time::{is_valid_timezone, parse_date, parse_monday};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::bot_events::enqueue_bot_event;
use crate::preseason::check_rounds;
use crate::{Db, Division, Error, League, MatchStatus, Organization, Result, Season, SeasonKind, SeasonStatus, SqlDate, UserRef};

fn is_snowflake(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn non_blank(name: &str) -> Result<()> {
    if name.trim().is_empty() { Err(Error::InvalidSetting("name".into())) } else { Ok(()) }
}

fn editable(status: SeasonStatus) -> Result<()> {
    match status {
        SeasonStatus::Draft | SeasonStatus::Registration => Ok(()),
        s => Err(Error::SeasonNotEditable(s)),
    }
}

pub(crate) async fn load_organization(conn: &mut PgConnection, id: Uuid) -> Result<Organization> {
    sqlx::query_as!(
        Organization,
        r#"select id, discord_guild_id, name, timezone, pickban_timeout_sec, admin_role_id, staff_role_id,
                  staff_channel_id, import_required, created_at as "created_at: _"
           from organizations where id = $1"#,
        id
    )
    .fetch_optional(conn)
    .await?
    .ok_or(Error::OrganizationNotFound)
}

pub(crate) async fn load_season(conn: &mut PgConnection, id: Uuid) -> Result<Season> {
    sqlx::query_as!(
        Season,
        r#"select id, organization_id, league_id, name, kind as "kind: _", status as "status: _", first_monday as "first_monday: _",
                  catchup_weeks, created_at as "created_at: _"
           from seasons where id = $1"#,
        id
    )
    .fetch_optional(conn)
    .await?
    .ok_or(Error::SeasonNotFound)
}

/// Sérialise l'inscription d'une équipe et la génération des calendriers. À prendre en premier, avant toute lecture.
/// `no key` : compatible avec les clés étrangères des écritures de roster concurrentes, donc sans interblocage avec elles.
pub(crate) async fn lock_season_registration(conn: &mut PgConnection, season_id: Uuid) -> Result<()> {
    sqlx::query!("select id from seasons where id = $1 for no key update", season_id).fetch_optional(conn).await?;
    Ok(())
}

pub(crate) async fn load_division(conn: &mut PgConnection, id: Uuid) -> Result<Division> {
    sqlx::query_as!(
        Division,
        r#"select id, organization_id, season_id, rank, name, discord_category_id, results_channel_id,
                  weekly_channel_id, chat_channel_id, playoff_teams, playoff_format, created_at as "created_at: _"
           from divisions where id = $1"#,
        id
    )
    .fetch_optional(conn)
    .await?
    .ok_or(Error::DivisionNotFound)
}

pub async fn organization_settings(db: &Db, organization_id: Uuid) -> Result<Organization> {
    load_organization(&mut *db.acquire().await?, organization_id).await
}

/// Champ absent = inchangé ; `Some(None)` sur un id Discord = remis à vide.
#[derive(Debug, Clone, Default)]
pub struct OrganizationSettingsPatch {
    pub name: Option<String>,
    pub timezone: Option<String>,
    pub pickban_timeout_sec: Option<i32>,
    pub admin_role_id: Option<Option<String>>,
    pub staff_role_id: Option<Option<String>>,
    pub staff_channel_id: Option<Option<String>>,
}

pub async fn update_organization_settings(
    db: &Db,
    organization_id: Uuid,
    patch: OrganizationSettingsPatch,
) -> Result<Organization> {
    if let Some(name) = &patch.name {
        non_blank(name)?;
    }
    if let Some(v) = patch.pickban_timeout_sec
        && !(30..=600).contains(&v)
    {
        return Err(Error::InvalidSetting("pickbanTimeoutSec must be 30..600".into()));
    }
    for (key, v) in [
        ("adminRoleId", &patch.admin_role_id),
        ("staffRoleId", &patch.staff_role_id),
        ("staffChannelId", &patch.staff_channel_id),
    ] {
        if let Some(Some(v)) = v
            && !is_snowflake(v)
        {
            return Err(Error::InvalidSetting(format!("{key} must be digits or null")));
        }
    }
    if let Some(tz) = &patch.timezone
        && !is_valid_timezone(tz)
    {
        return Err(Error::InvalidTimezone(tz.clone()));
    }

    let mut tx = db.begin().await?;
    let mut org = load_organization(&mut tx, organization_id).await?;
    if let Some(tz) = &patch.timezone
        && *tz != org.timezone
    {
        let locked = sqlx::query_scalar!(
            "select exists (select 1 from seasons where organization_id = $1 and status in ('registration', 'running'))",
            organization_id
        )
        .fetch_one(&mut *tx)
        .await?;
        if locked == Some(true) {
            return Err(Error::TimezoneLocked);
        }
    }
    if let Some(v) = patch.name {
        org.name = v;
    }
    if let Some(v) = patch.timezone {
        org.timezone = v;
    }
    if let Some(v) = patch.pickban_timeout_sec {
        org.pickban_timeout_sec = v;
    }
    if let Some(v) = patch.admin_role_id {
        org.admin_role_id = v;
    }
    if let Some(v) = patch.staff_role_id {
        org.staff_role_id = v;
    }
    if let Some(v) = patch.staff_channel_id {
        org.staff_channel_id = v;
    }
    sqlx::query!(
        "update organizations set name = $2, timezone = $3, pickban_timeout_sec = $4, admin_role_id = $5,
         staff_role_id = $6, staff_channel_id = $7 where id = $1",
        organization_id,
        org.name,
        org.timezone,
        org.pickban_timeout_sec,
        org.admin_role_id,
        org.staff_role_id,
        org.staff_channel_id
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(org)
}

pub async fn list_leagues(db: &Db, organization_id: Uuid) -> Result<Vec<League>> {
    Ok(sqlx::query_as!(
        League,
        r#"select id, organization_id, name, created_at as "created_at: _" from leagues
           where organization_id = $1 order by created_at, name"#,
        organization_id
    )
    .fetch_all(db)
    .await?)
}

pub async fn create_league(db: &Db, organization_id: Uuid, name: &str) -> Result<League> {
    non_blank(name)?;
    Ok(sqlx::query_as!(
        League,
        r#"insert into leagues (organization_id, name) values ($1, $2)
           returning id, organization_id, name, created_at as "created_at: _""#,
        organization_id,
        name
    )
    .fetch_one(db)
    .await?)
}

fn monday(date: &str) -> Result<SqlDate> {
    parse_monday(date).map(SqlDate::from).map_err(|_| Error::NotAMonday(date.into()))
}

fn check_catchup(n: i32) -> Result<()> {
    if n == 1 || n == 2 { Ok(()) } else { Err(Error::InvalidSetting("catchupWeeks must be 1 or 2".into())) }
}

/// Saison en brouillon. `preseason_weeks` : durée de la pré-saison, qui se termine au premier lundi (`None` : sans
/// pré-saison) ; modifiable ensuite par [`crate::preseason::set_preseason_config`].
pub async fn create_season(
    db: &Db,
    league_id: Uuid,
    name: &str,
    first_monday: &str,
    catchup_weeks: i32,
    preseason_weeks: Option<i32>,
) -> Result<Season> {
    let conn = &mut *db.acquire().await?;
    insert_season(conn, league_id, name, first_monday, catchup_weeks, preseason_weeks, SeasonKind::Season).await
}

/// Corps de [`create_season`], sur la connexion de l'appelant.
pub(crate) async fn insert_season(
    conn: &mut PgConnection,
    league_id: Uuid,
    name: &str,
    first_monday: &str,
    catchup_weeks: i32,
    preseason_weeks: Option<i32>,
    kind: SeasonKind,
) -> Result<Season> {
    let first_monday = match kind {
        SeasonKind::Season => monday(first_monday)?,
        // Un tournoi commence n'importe quel jour.
        SeasonKind::Tournament => parse_date(first_monday).map_err(|e| Error::InvalidSetting(e.to_string()))?.into(),
    };
    check_catchup(catchup_weeks)?;
    non_blank(name)?;
    preseason_weeks.map(check_rounds).transpose()?;
    let org = sqlx::query_scalar!("select organization_id from leagues where id = $1", league_id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or(Error::LeagueNotFound)?;
    Ok(sqlx::query_as!(
        Season,
        r#"insert into seasons (organization_id, league_id, name, first_monday, catchup_weeks, status,
                                preseason_rounds, preseason_first_monday, preseason_required, kind)
           values ($1, $2, $3, $4, $5, 'draft', $6, $4::date - 7 * $6::int, $6::int is not null, $7)
           returning id, organization_id, league_id, name, kind as "kind: _", status as "status: _", first_monday as "first_monday: _",
                     catchup_weeks, created_at as "created_at: _""#,
        org,
        league_id,
        name,
        first_monday as _,
        catchup_weeks,
        preseason_weeks,
        kind as _
    )
    .fetch_one(conn)
    .await?)
}

pub(crate) async fn season_has_schedule(conn: &mut PgConnection, season_id: Uuid) -> Result<bool> {
    Ok(sqlx::query_scalar!(
        "select exists (select 1 from weeks w join divisions d on d.id = w.division_id where d.season_id = $1 and d.kind = 'division')",
        season_id
    )
    .fetch_one(conn)
    .await?
        == Some(true))
}

#[derive(Debug, Clone, Default)]
pub struct SeasonPatch {
    pub name: Option<String>,
    pub first_monday: Option<String>,
    pub catchup_weeks: Option<i32>,
}

pub async fn update_season(db: &Db, season_id: Uuid, patch: SeasonPatch) -> Result<Season> {
    if let Some(name) = &patch.name {
        non_blank(name)?;
    }
    let first_monday = patch.first_monday.as_deref().map(monday).transpose()?;
    if let Some(n) = patch.catchup_weeks {
        check_catchup(n)?;
    }
    let mut tx = db.begin().await?;
    let mut season = load_season(&mut tx, season_id).await?;
    if first_monday.is_some() {
        // Date contrôlée comme un lundi : réservé aux saisons.
        season.ensure_not_tournament()?;
    }
    if (first_monday.is_some() || patch.catchup_weeks.is_some()) && season_has_schedule(&mut tx, season_id).await? {
        return Err(Error::ScheduleExists);
    }
    if let Some(v) = patch.name {
        season.name = v;
    }
    if let Some(v) = first_monday {
        season.first_monday = v;
    }
    if let Some(v) = patch.catchup_weeks {
        season.catchup_weeks = v;
    }
    sqlx::query!(
        "update seasons set name = $2, first_monday = $3, catchup_weeks = $4 where id = $1",
        season_id,
        season.name,
        season.first_monday as _,
        season.catchup_weeks
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(season)
}

const ALLOWED: [(SeasonStatus, SeasonStatus); 3] = [
    (SeasonStatus::Draft, SeasonStatus::Registration),
    (SeasonStatus::Registration, SeasonStatus::Draft),
    (SeasonStatus::Registration, SeasonStatus::Running),
];

pub async fn set_season_status(db: &Db, season_id: Uuid, to: SeasonStatus) -> Result<Season> {
    let mut tx = db.begin().await?;
    let mut season = load_season(&mut tx, season_id).await?;
    if !ALLOWED.contains(&(season.status, to)) {
        return Err(Error::InvalidTransition(format!("{:?} -> {to:?}", season.status)));
    }
    if to == SeasonStatus::Running {
        // Un tournoi démarre par `tournament::start_tournament`.
        season.ensure_not_tournament()?;
        let divs = sqlx::query!(
            r#"select d.name,
                      (select count(*) from weeks w where w.division_id = d.id) as "weeks!",
                      (select count(*) from season_teams st where st.division_id = d.id) as "teams!"
               from divisions d where d.season_id = $1 and d.kind = 'division' order by d.rank"#,
            season_id
        )
        .fetch_all(&mut *tx)
        .await?;
        let mut missing = vec![];
        if divs.is_empty() {
            missing.push("no division".to_string());
        }
        for d in divs {
            if d.weeks == 0 {
                missing.push(format!("division \"{}\" has no schedule", d.name));
            }
            if d.teams < 2 {
                missing.push(format!("division \"{}\" has {} team(s), at least 2 required", d.name, d.teams));
            }
        }
        if !missing.is_empty() {
            return Err(Error::SeasonNotReady(missing));
        }
    }
    sqlx::query!("update seasons set status = $2 where id = $1", season_id, to as _).execute(&mut *tx).await?;
    tx.commit().await?;
    season.status = to;
    Ok(season)
}

#[derive(Debug, Clone)]
pub struct DivisionOverview {
    pub division: Division,
    pub team_count: i64,
    pub has_schedule: bool,
    pub matches_by_status: BTreeMap<String, i64>,
}

#[derive(Debug, Clone)]
pub struct SeasonOverview {
    pub season: Season,
    pub league: League,
    pub divisions: Vec<DivisionOverview>,
    pub unplaced_team_count: i64,
}

pub async fn season_admin_overview(db: &Db, season_id: Uuid) -> Result<SeasonOverview> {
    let mut conn = db.acquire().await?;
    let season = load_season(&mut conn, season_id).await?;
    let league = sqlx::query_as!(
        League,
        r#"select id, organization_id, name, created_at as "created_at: _" from leagues where id = $1"#,
        season.league_id
    )
    .fetch_one(&mut *conn)
    .await?;
    let divs =
        sqlx::query_scalar!("select id from divisions where season_id = $1 and kind = 'division' order by rank", season_id)
            .fetch_all(&mut *conn)
            .await?;
    let team_counts: HashMap<Option<Uuid>, i64> = sqlx::query!(
        r#"select division_id, count(*) as "n!" from season_teams where season_id = $1 group by division_id"#,
        season_id
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(|r| (r.division_id, r.n))
    .collect();
    let scheduled: HashSet<Uuid> = sqlx::query_scalar!(
        "select distinct w.division_id from weeks w join divisions d on d.id = w.division_id where d.season_id = $1",
        season_id
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .collect();
    let match_counts = sqlx::query!(
        r#"select m.division_id, m.status::text as "status!", count(*) as "n!"
           from matches m join divisions d on d.id = m.division_id where d.season_id = $1
           group by m.division_id, m.status"#,
        season_id
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut divisions = vec![];
    for id in divs {
        divisions.push(DivisionOverview {
            division: load_division(&mut conn, id).await?,
            team_count: team_counts.get(&Some(id)).copied().unwrap_or(0),
            has_schedule: scheduled.contains(&id),
            matches_by_status: match_counts.iter().filter(|m| m.division_id == id).map(|m| (m.status.clone(), m.n)).collect(),
        });
    }
    Ok(SeasonOverview { season, league, divisions, unplaced_team_count: team_counts.get(&None).copied().unwrap_or(0) })
}

fn check_rank(rank: i32) -> Result<()> {
    if rank < 1 { Err(Error::InvalidRank) } else { Ok(()) }
}

pub async fn create_division(db: &Db, season_id: Uuid, name: &str, rank: i32) -> Result<Division> {
    create_division_with_playoffs(db, season_id, name, rank, None).await
}

pub async fn create_division_with_playoffs(
    db: &Db,
    season_id: Uuid,
    name: &str,
    rank: i32,
    playoffs: Option<PlayoffConfig>,
) -> Result<Division> {
    check_rank(rank)?;
    non_blank(name)?;
    let mut tx = db.begin().await?;
    let season = load_season(&mut tx, season_id).await?;
    editable(season.status)?;
    season.ensure_not_tournament()?;
    let id = create_division_on(&mut tx, &season, name, rank).await?.id;
    crate::playoffs::check_playoff_size(playoffs)?;
    crate::playoffs::write_config(&mut tx, id, playoffs).await?;
    let division = load_division(&mut tx, id).await?;
    tx.commit().await?;
    Ok(division)
}

/// Corps de [`create_division`], dans la transaction de l'appelant.
pub(crate) async fn create_division_on(conn: &mut PgConnection, season: &Season, name: &str, rank: i32) -> Result<Division> {
    let taken =
        sqlx::query_scalar!("select exists (select 1 from divisions where season_id = $1 and rank = $2)", season.id, rank)
            .fetch_one(&mut *conn)
            .await?;
    if taken == Some(true) {
        return Err(Error::RankTaken(rank));
    }
    let id = sqlx::query_scalar!(
        "insert into divisions (organization_id, season_id, name, rank) values ($1, $2, $3, $4) returning id",
        season.organization_id,
        season.id,
        name,
        rank
    )
    .fetch_one(&mut *conn)
    .await?;
    let division = load_division(conn, id).await?;
    enqueue_bot_event(conn, season.organization_id, "division.created", &serde_json::json!({ "division_id": id })).await?;
    Ok(division)
}

pub async fn update_division(db: &Db, division_id: Uuid, name: Option<&str>, rank: Option<i32>) -> Result<Division> {
    if let Some(rank) = rank {
        check_rank(rank)?;
    }
    if let Some(name) = name {
        non_blank(name)?;
    }
    let mut tx = db.begin().await?;
    let mut division = load_division(&mut tx, division_id).await?;
    let old_name = division.name.clone();
    if let Some(rank) = rank.filter(|r| *r != division.rank) {
        editable(load_season(&mut tx, division.season_id).await?.status)?;
        let taken = sqlx::query_scalar!(
            "select exists (select 1 from divisions where season_id = $1 and rank = $2 and id <> $3)",
            division.season_id,
            rank,
            division_id
        )
        .fetch_one(&mut *tx)
        .await?;
        if taken == Some(true) {
            return Err(Error::RankTaken(rank));
        }
        division.rank = rank;
    }
    if let Some(name) = name {
        division.name = name.to_string();
    }
    sqlx::query!("update divisions set name = $2, rank = $3 where id = $1", division_id, division.name, division.rank)
        .execute(&mut *tx)
        .await?;
    if name.is_some_and(|n| n != old_name) {
        let payload = serde_json::json!({ "division_id": division_id });
        enqueue_bot_event(&mut tx, division.organization_id, "division.renamed", &payload).await?;
    }
    tx.commit().await?;
    Ok(division)
}

/// Ce dont le bot a besoin pour créer ou renommer les salons d'une division.
#[derive(Debug, Clone)]
pub struct DivisionDiscordTarget {
    pub division: Division,
    pub season_name: String,
    pub guild_id: String,
}

/// `None` si la division a disparu depuis l'événement (rien à faire côté Discord).
pub async fn division_discord_target(db: &Db, division_id: Uuid) -> Result<Option<DivisionDiscordTarget>> {
    let mut conn = db.acquire().await?;
    let division = match load_division(&mut conn, division_id).await {
        Ok(d) => d,
        Err(Error::DivisionNotFound) => return Ok(None),
        Err(e) => return Err(e),
    };
    let season_name = load_season(&mut conn, division.season_id).await?.name;
    let guild_id = load_organization(&mut conn, division.organization_id).await?.discord_guild_id;
    Ok(Some(DivisionDiscordTarget { division, season_name, guild_id }))
}

/// Enregistre un identifiant de salon ; `column` est l'une des quatre colonnes Discord de `divisions`.
pub async fn set_division_channel(db: &Db, division_id: Uuid, column: DivisionChannel, discord_id: &str) -> Result<()> {
    let sql = match column {
        DivisionChannel::Category => "update divisions set discord_category_id = $2 where id = $1",
        DivisionChannel::Results => "update divisions set results_channel_id = $2 where id = $1",
        DivisionChannel::Weekly => "update divisions set weekly_channel_id = $2 where id = $1",
        DivisionChannel::Chat => "update divisions set chat_channel_id = $2 where id = $1",
    };
    sqlx::query(sql).bind(division_id).bind(discord_id).execute(db).await?;
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DivisionChannel {
    Category,
    Results,
    Weekly,
    Chat,
}

pub async fn delete_division(db: &Db, division_id: Uuid) -> Result<()> {
    let mut tx = db.begin().await?;
    let division = load_division(&mut tx, division_id).await?;
    load_season(&mut tx, division.season_id).await?.ensure_not_tournament()?;
    let busy = sqlx::query_scalar!(
        "select exists (select 1 from weeks where division_id = $1) or exists (select 1 from season_teams where division_id = $1)",
        division_id
    )
    .fetch_one(&mut *tx)
    .await?;
    if busy == Some(true) {
        return Err(Error::DivisionNotEmpty);
    }
    sqlx::query!("delete from divisions where id = $1", division_id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

/// Supprime semaines et matchs d'une division tant qu'aucun match n'a quitté l'état « non planifié ».
/// Renvoie (semaines, matchs) supprimés. Jamais le conteneur de pré-saison : ses matchs libres seraient perdus.
pub async fn clear_division_schedule(db: &Db, division_id: Uuid) -> Result<(u64, u64)> {
    let mut tx = db.begin().await?;
    let division = load_division(&mut tx, division_id).await?;
    editable(load_season(&mut tx, division.season_id).await?.status)?;
    // Rang 0 : conteneur de pré-saison (CHECK `divisions_rank`).
    if division.rank == 0 {
        return Err(Error::DivisionNotFound);
    }
    let started = sqlx::query_scalar!(
        "select exists (select 1 from matches where division_id = $1 and status <> $2)",
        division_id,
        MatchStatus::Unscheduled as _
    )
    .fetch_one(&mut *tx)
    .await?;
    if started == Some(true) {
        return Err(Error::ScheduleStarted);
    }
    let m = sqlx::query!("delete from matches where division_id = $1", division_id).execute(&mut *tx).await?.rows_affected();
    let w = sqlx::query!("delete from weeks where division_id = $1", division_id).execute(&mut *tx).await?.rows_affected();
    tx.commit().await?;
    Ok((w, m))
}

pub async fn set_division_staff(db: &Db, division_id: Uuid, user_ids: &[Uuid]) -> Result<()> {
    let mut ids: Vec<Uuid> = user_ids.to_vec();
    ids.sort();
    ids.dedup();
    let mut tx = db.begin().await?;
    let division = load_division(&mut tx, division_id).await?;
    if !ids.is_empty() {
        let found: HashSet<Uuid> =
            sqlx::query_scalar!("select id from users where id = any($1)", &ids).fetch_all(&mut *tx).await?.into_iter().collect();
        let unknown: Vec<String> = ids.iter().filter(|i| !found.contains(i)).map(Uuid::to_string).collect();
        if !unknown.is_empty() {
            return Err(Error::UserNotFound(unknown.join(", ")));
        }
    }
    sqlx::query!("delete from division_staff where division_id = $1", division_id).execute(&mut *tx).await?;
    sqlx::query!(
        "insert into division_staff (organization_id, division_id, user_id) select $1, $2, unnest($3::uuid[])",
        division.organization_id,
        division_id,
        &ids
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Ajoute un référent (idempotent) : atomique, sans relire la liste.
pub async fn add_division_staff(db: &Db, division_id: Uuid, user_id: Uuid) -> Result<()> {
    let division = load_division(&mut *db.acquire().await?, division_id).await?;
    let exists = sqlx::query_scalar!("select exists (select 1 from users where id = $1)", user_id).fetch_one(db).await?;
    if exists != Some(true) {
        return Err(Error::UserNotFound(user_id.to_string()));
    }
    sqlx::query!(
        "insert into division_staff (organization_id, division_id, user_id) values ($1, $2, $3) on conflict do nothing",
        division.organization_id,
        division_id,
        user_id
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Retire un référent (idempotent).
pub async fn remove_division_staff(db: &Db, division_id: Uuid, user_id: Uuid) -> Result<()> {
    sqlx::query!("delete from division_staff where division_id = $1 and user_id = $2", division_id, user_id).execute(db).await?;
    Ok(())
}

pub async fn list_division_staff(db: &Db, division_id: Uuid) -> Result<Vec<UserRef>> {
    Ok(sqlx::query_as!(
        UserRef,
        "select u.id as user_id, u.discord_id, u.discord_username from division_staff ds
         join users u on u.id = ds.user_id where ds.division_id = $1 order by lower(u.discord_username)",
        division_id
    )
    .fetch_all(db)
    .await?)
}

/// Motif `ilike` « contient `query` », jokers `%`, `_` et antislash échappés.
pub(crate) fn like_pattern(query: &str) -> String {
    let escaped: String =
        query.chars().flat_map(|c| if matches!(c, '\\' | '%' | '_') { vec!['\\', c] } else { vec![c] }).collect();
    format!("%{escaped}%")
}

/// Limite v1 : `users` n'a pas d'`organization_id` ; l'organisation étant unique en v1, la recherche porte sur
/// toute la table. `organization_id` devra filtrer quand le multi-organisation arrivera.
pub async fn search_users(db: &Db, _organization_id: Uuid, query: &str, limit: i64) -> Result<Vec<UserRef>> {
    Ok(sqlx::query_as!(
        UserRef,
        "select id as user_id, discord_id, discord_username from users
         where discord_username ilike $1 order by discord_username limit $2",
        like_pattern(query),
        limit
    )
    .fetch_all(db)
    .await?)
}
