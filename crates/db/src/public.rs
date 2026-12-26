//! Lectures publiques (accueil, saison, calendrier, match, équipes, joueur). Aucune donnée non publique :
//! ni id Discord, ni jeton, ni `nintendo_links`.

use std::collections::HashMap;

use jiff::Timestamp;
use splat_core::score::Score;
use splat_core::standings::StandingRow;
use splat_core::{Game, Side};
use uuid::Uuid;

use crate::match_scores::{division_matches, games_of, scores};
use crate::players::{NameEntry, player_profile};
use crate::standings::{DivisionLink, StandingLine, division_standings};
use crate::teams::registration_closes_at;
use crate::{
    Db, DivisionKind, Error, MapMode, MatchKind, MatchStatus, PickbanKind, Result, SeasonKind, SeasonStatus, SqlDate, Ts,
    WeekKind, ts,
};

#[derive(Debug, Clone)]
pub struct TeamName {
    pub team_id: Uuid,
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct SeasonLine {
    pub id: Uuid,
    pub name: String,
    pub kind: SeasonKind,
}

/// Tournoi publié, démarré ou non.
#[derive(Debug, Clone)]
pub struct TournamentLine {
    pub id: Uuid,
    pub name: String,
    pub status: SeasonStatus,
    pub starts_at: Ts,
    pub teams: i64,
}

#[derive(Debug, Clone)]
pub struct RunningSeason {
    pub id: Uuid,
    pub name: String,
    /// Semaines régulières commencées (0 avant la première).
    pub current_week: i64,
    pub regular_weeks: i64,
}

#[derive(Debug, Clone)]
pub struct RegistrationSeason {
    pub id: Uuid,
    pub name: String,
    /// Équipes inscrites, par ordre alphabétique (leur nombre = `teams.len()`).
    pub teams: Vec<TeamName>,
    /// Fermeture automatique des inscriptions ; `None` : au démarrage de la saison.
    pub closes_at: Option<Timestamp>,
}

#[derive(Debug, Clone)]
pub struct HomeSummary {
    /// Saisons seulement : un tournoi ne remplace jamais la saison en cours.
    pub running: Option<RunningSeason>,
    pub registration: Option<RegistrationSeason>,
    pub finished: Vec<SeasonLine>,
    /// Les plus récents d'abord.
    pub tournaments: Vec<TournamentLine>,
}

async fn registered_teams(db: &Db, season_id: Uuid) -> Result<Vec<TeamName>> {
    Ok(sqlx::query_as!(
        TeamName,
        "select t.id as team_id, t.name from season_teams st join teams t on t.id = st.team_id
         where st.season_id = $1 order by lower(t.name), t.name",
        season_id
    )
    .fetch_all(db)
    .await?)
}

pub async fn home_summary(db: &Db, organization_id: Uuid, now: Timestamp) -> Result<HomeSummary> {
    let latest = |status: SeasonStatus| async move {
        sqlx::query!(
            r#"select id, name from seasons where organization_id = $1 and status = $2 and kind = 'season'
               order by first_monday desc limit 1"#,
            organization_id,
            status as SeasonStatus
        )
        .fetch_optional(db)
        .await
    };
    let running = match latest(SeasonStatus::Running).await? {
        Some(s) => {
            let w = sqlx::query!(
                r#"select count(distinct w.index) filter (where w.starts_at <= $2) as "current!",
                          count(distinct w.index) as "total!"
                   from weeks w join divisions d on d.id = w.division_id
                   where d.season_id = $1 and w.kind = 'regular'"#,
                s.id,
                ts(now) as _
            )
            .fetch_one(db)
            .await?;
            Some(RunningSeason { id: s.id, name: s.name, current_week: w.current, regular_weeks: w.total })
        }
        None => None,
    };
    let registration = match latest(SeasonStatus::Registration).await? {
        Some(s) => Some(RegistrationSeason {
            teams: registered_teams(db, s.id).await?,
            closes_at: registration_closes_at(db, s.id).await?,
            id: s.id,
            name: s.name,
        }),
        None => None,
    };
    let finished = sqlx::query_as!(
        SeasonLine,
        r#"select id, name, kind as "kind: _" from seasons where organization_id = $1 and status = 'finished' and kind = 'season'
           order by first_monday desc limit 5"#,
        organization_id
    )
    .fetch_all(db)
    .await?;
    let tournaments = sqlx::query_as!(
        TournamentLine,
        r#"select s.id, s.name, s.status as "status: _", s.starts_at as "starts_at!: _",
                  (select count(*) from season_teams st
                   where st.season_id = s.id and (s.status = 'registration' or st.division_id is not null)) as "teams!"
           from seasons s where s.organization_id = $1 and s.kind = 'tournament' and s.status <> 'draft'
           order by s.first_monday desc limit 5"#,
        organization_id
    )
    .fetch_all(db)
    .await?;
    Ok(HomeSummary { running, registration, finished, tournaments })
}

#[derive(Debug, Clone)]
pub struct DivisionSummary {
    pub id: Uuid,
    pub name: String,
    pub rank: i32,
    /// Trois premiers du classement.
    pub top: Vec<StandingLine>,
}

#[derive(Debug, Clone)]
pub struct SeasonWeek {
    pub index: i32,
    pub kind: WeekKind,
    pub starts_at: Ts,
    pub ends_at: Ts,
}

#[derive(Debug, Clone)]
pub struct SeasonPage {
    pub id: Uuid,
    pub name: String,
    pub kind: SeasonKind,
    pub status: SeasonStatus,
    pub first_monday: SqlDate,
    /// Tournoi seulement.
    pub starts_at: Option<Ts>,
    pub divisions: Vec<DivisionSummary>,
    /// Semaines de la saison (toutes divisions confondues, dates min/max par index).
    pub weeks: Vec<SeasonWeek>,
    /// Équipes inscrites, placées ou non : uniquement pour une saison en inscription.
    pub registered_teams: Option<Vec<TeamName>>,
    /// Conteneur de la pré-saison, s'il existe (sa page est `/divisions/{id}`).
    pub preseason: Option<Uuid>,
}

/// Semaines des divisions d'une saison (pré-saison exclue), dates min/max par index.
pub async fn season_weeks(db: &Db, season_id: Uuid) -> Result<Vec<SeasonWeek>> {
    Ok(sqlx::query_as!(
        SeasonWeek,
        r#"select w.index, w.kind as "kind: _", min(w.starts_at) as "starts_at!: _", max(w.ends_at) as "ends_at!: _"
           from weeks w join divisions d on d.id = w.division_id where d.season_id = $1 and d.kind = 'division'
           group by w.index, w.kind order by w.index"#,
        season_id
    )
    .fetch_all(db)
    .await?)
}

/// Équipes placées de chaque division des saisons données, par ordre alphabétique.
pub async fn teams_by_division(db: &Db, season_ids: &[Uuid]) -> Result<HashMap<Uuid, Vec<TeamName>>> {
    let rows = sqlx::query!(
        r#"select st.division_id as "division_id!", t.id as team_id, t.name from season_teams st join teams t on t.id = st.team_id
           where st.season_id = any($1) and st.division_id is not null order by lower(t.name), t.name"#,
        season_ids
    )
    .fetch_all(db)
    .await?;
    let mut by_division: HashMap<Uuid, Vec<TeamName>> = HashMap::new();
    for r in rows {
        by_division.entry(r.division_id).or_default().push(TeamName { team_id: r.team_id, name: r.name });
    }
    Ok(by_division)
}

pub async fn season_page(db: &Db, season_id: Uuid) -> Result<Option<SeasonPage>> {
    let Some(s) = sqlx::query!(
        r#"select id, name, kind as "kind: SeasonKind", status as "status: SeasonStatus", first_monday as "first_monday: SqlDate",
                  starts_at as "starts_at: Ts"
           from seasons where id = $1 and status <> 'draft'"#,
        season_id
    )
    .fetch_optional(db)
    .await?
    else {
        return Ok(None);
    };
    let mut divisions = vec![];
    for d in
        sqlx::query!("select id, name, rank from divisions where season_id = $1 and kind = 'division' order by rank", season_id)
            .fetch_all(db)
            .await?
    {
        let top = division_standings(db, d.id).await?.map(|st| st.rows.into_iter().take(3).collect()).unwrap_or_default();
        divisions.push(DivisionSummary { id: d.id, name: d.name, rank: d.rank, top });
    }
    let weeks = season_weeks(db, season_id).await?;
    let registered_teams =
        if s.status == SeasonStatus::Registration { Some(registered_teams(db, season_id).await?) } else { None };
    let preseason = sqlx::query_scalar!("select id from divisions where season_id = $1 and kind = 'preseason'", season_id)
        .fetch_optional(db)
        .await?;
    Ok(Some(SeasonPage {
        id: s.id,
        name: s.name,
        kind: s.kind,
        status: s.status,
        first_monday: s.first_monday,
        starts_at: s.starts_at,
        divisions,
        weeks,
        registered_teams,
        preseason,
    }))
}

#[derive(Debug, Clone)]
pub struct TeamRef {
    pub season_team_id: Uuid,
    pub team_id: Uuid,
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct ScheduleMatch {
    pub id: Uuid,
    pub kind: MatchKind,
    pub status: MatchStatus,
    pub team_a: TeamRef,
    pub team_b: TeamRef,
    pub scheduled_at: Option<Ts>,
    /// `None` tant que le match n'est pas terminé.
    pub score: Option<Score>,
    /// Reporté : joué (ou à jouer) dans une autre semaine que celle d'origine.
    pub postponed: bool,
    /// Match libre de pré-saison.
    pub free: bool,
}

#[derive(Debug, Clone)]
pub struct ScheduleWeek {
    pub id: Uuid,
    pub index: i32,
    pub kind: WeekKind,
    pub starts_at: Ts,
    pub ends_at: Ts,
    pub matches: Vec<ScheduleMatch>,
    /// Équipe au repos (pré-saison), une fois la semaine publiée.
    pub rest: Option<TeamRef>,
}

#[derive(Debug, Clone)]
pub struct DivisionSchedule {
    pub division_id: Uuid,
    pub kind: DivisionKind,
    pub division_name: String,
    pub season_id: Uuid,
    pub season_name: String,
    pub season_kind: SeasonKind,
    pub weeks: Vec<ScheduleWeek>,
}

async fn division_teams(db: &Db, division_id: Uuid) -> Result<HashMap<Uuid, TeamRef>> {
    Ok(sqlx::query_as!(
        TeamRef,
        "select st.id as season_team_id, t.id as team_id, t.name from season_teams st join teams t on t.id = st.team_id
         where st.division_id = $1",
        division_id
    )
    .fetch_all(db)
    .await?
    .into_iter()
    .map(|t| (t.season_team_id, t))
    .collect())
}

/// Équipe d'un match : connue de la division, sinon (équipe déplacée) lue en base.
async fn team_ref(db: &Db, known: &HashMap<Uuid, TeamRef>, season_team_id: Uuid) -> Result<TeamRef> {
    if let Some(t) = known.get(&season_team_id) {
        return Ok(t.clone());
    }
    sqlx::query_as!(
        TeamRef,
        "select st.id as season_team_id, t.id as team_id, t.name from season_teams st join teams t on t.id = st.team_id
         where st.id = $1",
        season_team_id
    )
    .fetch_optional(db)
    .await?
    .ok_or(Error::TeamNotFound)
}

pub async fn division_schedule(db: &Db, division_id: Uuid) -> Result<Option<DivisionSchedule>> {
    let Some(head) = crate::standings::division_head(db, division_id).await?.filter(|h| h.season_status != SeasonStatus::Draft)
    else {
        return Ok(None);
    };
    let teams = division_teams(db, division_id).await?;
    let mut conn = db.acquire().await?;
    let matches = division_matches(&mut conn, division_id).await?;
    let by_id = scores(&mut conn, &matches).await?;
    let origins: HashMap<Uuid, (Uuid, bool)> = sqlx::query!(
        r#"select id, original_week_id, preseason_origin is not distinct from 'free' as "free!" from matches where division_id = $1"#,
        division_id
    )
    .fetch_all(db)
    .await?
    .into_iter()
    .map(|r| (r.id, (r.original_week_id, r.free)))
    .collect();
    let mut weeks: Vec<ScheduleWeek> = sqlx::query!(
        r#"select id, index, kind as "kind: WeekKind", starts_at as "starts_at: Ts", ends_at as "ends_at: Ts"
           from weeks where division_id = $1 order by index"#,
        division_id
    )
    .fetch_all(db)
    .await?
    .into_iter()
    .map(|w| ScheduleWeek {
        id: w.id,
        index: w.index,
        kind: w.kind,
        starts_at: w.starts_at,
        ends_at: w.ends_at,
        matches: vec![],
        rest: None,
    })
    .collect();
    let rests = sqlx::query!(
        "select b.week_id, b.season_team_id from preseason_byes b join weeks w on w.id = b.week_id
         where w.division_id = $1 and w.published_at is not null",
        division_id
    )
    .fetch_all(db)
    .await?;
    for r in rests {
        let team = team_ref(db, &teams, r.season_team_id).await?;
        if let Some(w) = weeks.iter_mut().find(|w| w.id == r.week_id) {
            w.rest = Some(team);
        }
    }
    for m in matches {
        let item = ScheduleMatch {
            id: m.id,
            kind: m.kind,
            status: m.status,
            team_a: team_ref(db, &teams, m.team_a_id).await?,
            team_b: team_ref(db, &teams, m.team_b_id).await?,
            scheduled_at: m.scheduled_at,
            score: by_id.get(&m.id).copied(),
            postponed: origins.get(&m.id).is_some_and(|o| o.0 != m.week_id),
            free: origins.get(&m.id).is_some_and(|o| o.1),
        };
        if let Some(w) = weeks.iter_mut().find(|w| w.id == m.week_id) {
            w.matches.push(item);
        }
    }
    Ok(Some(DivisionSchedule {
        division_id,
        kind: head.kind,
        division_name: head.name,
        season_id: head.season_id,
        season_name: head.season_name,
        season_kind: head.season_kind,
        weeks,
    }))
}

#[derive(Debug, Clone)]
pub struct WeekRef {
    pub id: Uuid,
    pub index: i32,
    pub kind: WeekKind,
    pub starts_at: Ts,
    pub ends_at: Ts,
    pub map_mode: MapMode,
}

#[derive(Debug, Clone)]
pub struct GameLine {
    pub game: Game,
    /// Manche 0 : pick/ban, non comptée dans le score.
    pub is_pickban: bool,
}

#[derive(Debug, Clone)]
pub struct PickbanLine {
    pub game_number: i32,
    pub kind: PickbanKind,
    pub side: Side,
    pub stage: Option<String>,
    pub timed_out: bool,
}

#[derive(Debug, Clone)]
pub struct MatchPage {
    pub id: Uuid,
    pub kind: MatchKind,
    pub status: MatchStatus,
    pub division: DivisionLink,
    pub season: SeasonLine,
    pub team_a: TeamRef,
    pub team_b: TeamRef,
    pub week: WeekRef,
    pub original_week: WeekRef,
    /// Match libre de pré-saison : il se joue jusqu'à `deadline`, pas seulement dans sa semaine.
    pub free: bool,
    /// Fin de la semaine, ou de la pré-saison pour un match libre.
    pub deadline: Ts,
    pub postponed: bool,
    pub scheduled_at: Option<Ts>,
    pub score: Option<Score>,
    pub games: Vec<GameLine>,
    /// Bans et picks dans l'ordre (vide hors pick/ban).
    pub pickban: Vec<PickbanLine>,
    pub roster_a: Vec<RosterPlayer>,
    pub roster_b: Vec<RosterPlayer>,
}

/// Joueur affiché d'une équipe de saison.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RosterPlayer {
    /// `None` : joueur de l'ancienne plateforme, rattaché à aucun compte.
    pub user_id: Option<Uuid>,
    /// Pseudo en jeu courant, sinon nom Discord ; pseudo d'origine pour l'ancienne plateforme.
    pub name: String,
    pub is_captain: bool,
}

/// Joueurs actifs par équipe de saison, suivis de ceux de l'ancienne plateforme. Équipe sans joueur : absente.
pub async fn rosters(db: &Db, season_team_ids: &[Uuid]) -> Result<HashMap<Uuid, Vec<RosterPlayer>>> {
    let rows = sqlx::query!(
        r#"select x.season_team_id as "season_team_id!", x.user_id, x.name as "name!", x.is_captain as "is_captain!" from (
               select re.season_team_id, u.id as user_id, re.is_captain, re.joined_at,
                      coalesce((select n.name from in_game_names n where n.user_id = u.id
                                order by n.valid_from desc, n.created_at desc limit 1), u.discord_username) as name
               from roster_entries re join users u on u.id = re.user_id where re.left_at is null
               union all
               select lr.season_team_id, c.user_id, lr.is_captain, null, lr.name from legacy_roster lr
               left join legacy_claims c on c.organization_id = lr.organization_id and c.legacy_player_id = lr.legacy_player_id and c.status = 'approved'
           ) x where x.season_team_id = any($1)
           order by x.joined_at nulls last, x.is_captain desc, lower(x.name)"#,
        season_team_ids
    )
    .fetch_all(db)
    .await?;
    let mut out: HashMap<Uuid, Vec<RosterPlayer>> = HashMap::new();
    for r in rows {
        out.entry(r.season_team_id).or_default().push(RosterPlayer {
            user_id: r.user_id,
            name: r.name,
            is_captain: r.is_captain,
        });
    }
    Ok(out)
}

async fn week_ref(db: &Db, week_id: Uuid) -> Result<WeekRef> {
    Ok(sqlx::query_as!(
        WeekRef,
        r#"select id, index, kind as "kind: _", starts_at as "starts_at: _", ends_at as "ends_at: _", map_mode as "map_mode: _"
           from weeks where id = $1"#,
        week_id
    )
    .fetch_one(db)
    .await?)
}

pub async fn match_page(db: &Db, match_id: Uuid) -> Result<Option<MatchPage>> {
    let Some(orig) =
        sqlx::query!(
            r#"select m.division_id, m.original_week_id, m.preseason_origin is not distinct from 'free' as "free!",
                      case when m.preseason_origin = 'free' then (select max(x.ends_at) from weeks x where x.division_id = m.division_id) else w.ends_at end as "deadline!: Ts"
               from matches m join weeks w on w.id = m.week_id where m.id = $1"#,
            match_id
        )
        .fetch_optional(db)
        .await?
    else {
        return Ok(None);
    };
    let mut conn = db.acquire().await?;
    let all = division_matches(&mut conn, orig.division_id).await?;
    let Some(m) = all.into_iter().find(|m| m.id == match_id) else { return Ok(None) };
    let score = scores(&mut conn, std::slice::from_ref(&m)).await?.remove(&m.id);
    let mut games: Vec<GameLine> = games_of(&mut conn, &[m.id])
        .await?
        .remove(&m.id)
        .unwrap_or_default()
        .into_iter()
        .map(|game| GameLine { is_pickban: game.number == 0, game })
        .collect();
    games.sort_by_key(|g| g.game.number);
    let pickban = sqlx::query!(
        r#"select game_number, kind as "kind: PickbanKind", side, stage, timed_out
           from pickban_actions where match_id = $1 order by at, created_at"#,
        m.id
    )
    .fetch_all(db)
    .await?
    .into_iter()
    .filter_map(|r| {
        Some(PickbanLine {
            game_number: r.game_number,
            kind: r.kind,
            side: Side::parse(&r.side)?,
            stage: r.stage,
            timed_out: r.timed_out,
        })
    })
    .collect();
    let head = crate::standings::division_head(db, m.division_id).await?.ok_or(Error::DivisionNotFound)?;
    if head.season_status == SeasonStatus::Draft {
        return Ok(None);
    }
    let known = HashMap::new();
    let mut players = rosters(db, &[m.team_a_id, m.team_b_id]).await?;
    Ok(Some(MatchPage {
        id: m.id,
        kind: m.kind,
        status: m.status,
        division: DivisionLink { id: head.id, name: head.name, rank: head.rank },
        season: SeasonLine { id: head.season_id, name: head.season_name, kind: head.season_kind },
        team_a: team_ref(db, &known, m.team_a_id).await?,
        team_b: team_ref(db, &known, m.team_b_id).await?,
        week: week_ref(db, m.week_id).await?,
        original_week: week_ref(db, orig.original_week_id).await?,
        free: orig.free,
        deadline: orig.deadline,
        postponed: m.week_id != orig.original_week_id,
        scheduled_at: m.scheduled_at,
        score,
        games,
        pickban,
        roster_a: players.remove(&m.team_a_id).unwrap_or_default(),
        roster_b: players.remove(&m.team_b_id).unwrap_or_default(),
    }))
}

#[derive(Debug, Clone)]
pub struct TeamEntry {
    pub id: Uuid,
    pub name: String,
    pub last_season: Option<SeasonLine>,
    pub last_division: Option<DivisionLink>,
}

/// Équipes de l'organisation (ordre alphabétique) avec leur dernière saison, ou à défaut leur dernier
/// tournoi, et leur division dans celle-ci.
pub async fn teams_directory(db: &Db, organization_id: Uuid) -> Result<Vec<TeamEntry>> {
    let rows = sqlx::query!(
        r#"select t.id, t.name, s.id as "season_id?", s.name as "season_name?", s.kind as "season_kind?: SeasonKind",
                  d.id as "division_id?", d.name as "division_name?", d.rank as "division_rank?"
           from teams t
           left join lateral (
               select st.season_id, st.division_id from season_teams st join seasons s on s.id = st.season_id
               where st.team_id = t.id and s.status <> 'draft'
               order by s.kind = 'season' desc, s.first_monday desc limit 1
           ) last on true
           left join seasons s on s.id = last.season_id
           left join divisions d on d.id = last.division_id
           where t.organization_id = $1 order by lower(t.name), t.name"#,
        organization_id
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| TeamEntry {
            id: r.id,
            name: r.name,
            last_season: r.season_id.zip(r.season_name).zip(r.season_kind).map(|((id, name), kind)| SeasonLine {
                id,
                name,
                kind,
            }),
            last_division: r.division_id.zip(r.division_name).zip(r.division_rank).map(|((id, name), rank)| DivisionLink {
                id,
                name,
                rank,
            }),
        })
        .collect())
}

#[derive(Debug, Clone)]
pub struct RosterLine {
    pub user_id: Uuid,
    pub discord_username: String,
    pub is_captain: bool,
    pub left_at: Option<Ts>,
}

#[derive(Debug, Clone)]
pub struct LegacyPlayer {
    pub legacy_player_id: i32,
    /// Compte rattaché (demande validée par le staff).
    pub user_id: Option<Uuid>,
    pub name: String,
    pub is_captain: bool,
}

#[derive(Debug, Clone)]
pub struct TeamSeason {
    pub season: SeasonLine,
    pub season_status: SeasonStatus,
    pub division: Option<DivisionLink>,
    /// Rang, bilan V-D, manches et points (final si la saison est terminée, courant sinon) ; `None` sans division.
    pub standing: Option<StandingRow<Uuid>>,
    pub roster: Vec<RosterLine>,
    /// Joueurs de l'ancienne plateforme.
    pub legacy_roster: Vec<LegacyPlayer>,
    /// Pseudos Discord des capitaines actifs.
    pub captains: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct TeamPage {
    pub id: Uuid,
    pub name: String,
    /// Plus récente d'abord.
    pub seasons: Vec<TeamSeason>,
}

async fn standing_of(db: &Db, division_id: Option<Uuid>, season_team_id: Uuid) -> Result<Option<StandingRow<Uuid>>> {
    let Some(division_id) = division_id else { return Ok(None) };
    Ok(division_standings(db, division_id)
        .await?
        .and_then(|s| s.rows.into_iter().find(|l| l.row.team_id == season_team_id).map(|l| l.row)))
}

async fn division_link(db: &Db, division_id: Option<Uuid>) -> Result<Option<DivisionLink>> {
    let Some(id) = division_id else { return Ok(None) };
    Ok(sqlx::query_as!(DivisionLink, "select id, name, rank from divisions where id = $1", id).fetch_optional(db).await?)
}

pub async fn team_page(db: &Db, team_id: Uuid) -> Result<Option<TeamPage>> {
    let Some(name) = sqlx::query_scalar!("select name from teams where id = $1", team_id).fetch_optional(db).await? else {
        return Ok(None);
    };
    let rows = sqlx::query!(
        r#"select st.id, st.division_id, s.id as season_id, s.name as season_name, s.kind as "kind: SeasonKind",
                  s.status as "status: SeasonStatus"
           from season_teams st join seasons s on s.id = st.season_id
           where st.team_id = $1 and s.status <> 'draft' order by s.first_monday desc"#,
        team_id
    )
    .fetch_all(db)
    .await?;
    let mut seasons = vec![];
    for r in rows {
        let roster: Vec<RosterLine> = sqlx::query_as!(
            RosterLine,
            r#"select u.id as user_id, u.discord_username, re.is_captain, re.left_at as "left_at: _"
               from roster_entries re join users u on u.id = re.user_id
               where re.season_team_id = $1 order by re.joined_at, re.id"#,
            r.id
        )
        .fetch_all(db)
        .await?;
        let legacy_roster = sqlx::query_as!(
            LegacyPlayer,
            r#"select lr.legacy_player_id, c.user_id as "user_id?", lr.name, lr.is_captain from legacy_roster lr
               left join legacy_claims c on c.organization_id = lr.organization_id and c.legacy_player_id = lr.legacy_player_id and c.status = 'approved'
               where lr.season_team_id = $1 order by lr.is_captain desc, lower(lr.name)"#,
            r.id
        )
        .fetch_all(db)
        .await?;
        seasons.push(TeamSeason {
            season: SeasonLine { id: r.season_id, name: r.season_name, kind: r.kind },
            season_status: r.status,
            division: division_link(db, r.division_id).await?,
            standing: standing_of(db, r.division_id, r.id).await?,
            captains: roster.iter().filter(|m| m.is_captain && m.left_at.is_none()).map(|m| m.discord_username.clone()).collect(),
            roster,
            legacy_roster,
        });
    }
    Ok(Some(TeamPage { id: team_id, name, seasons }))
}

#[derive(Debug, Clone)]
pub struct PlayerSeason {
    pub season: SeasonLine,
    pub team: TeamName,
    pub division: Option<DivisionLink>,
    /// Bilan de l'équipe dans sa division.
    pub standing: Option<StandingRow<Uuid>>,
}

#[derive(Debug, Clone)]
pub struct PlayerPage {
    pub discord_username: String,
    pub in_game_name: Option<String>,
    /// Du plus récent au plus ancien.
    pub in_game_names: Vec<NameEntry>,
    /// Plus récente d'abord.
    pub seasons: Vec<PlayerSeason>,
}

pub async fn player_page(db: &Db, user_id: Uuid) -> Result<Option<PlayerPage>> {
    let profile = match player_profile(db, user_id).await {
        Ok(p) => p,
        Err(Error::PlayerNotFound) => return Ok(None),
        Err(e) => return Err(e),
    };
    let rows = sqlx::query!(
        r#"select s.id as season_id, s.name as season_name, s.kind as "kind: SeasonKind", st.id as season_team_id, st.division_id,
                  t.id as team_id, t.name as team_name
           from (select season_team_id, joined_at from roster_entries where user_id = $1
                 union all
                 select lr.season_team_id, null from legacy_roster lr
                 join legacy_claims c on c.organization_id = lr.organization_id and c.legacy_player_id = lr.legacy_player_id
                 where c.user_id = $1 and c.status = 'approved') re
           join season_teams st on st.id = re.season_team_id
           join seasons s on s.id = st.season_id
           join teams t on t.id = st.team_id
           where s.status <> 'draft'
           group by s.id, s.first_monday, st.id, t.id
           order by s.first_monday desc, min(re.joined_at) desc, st.id"#,
        user_id
    )
    .fetch_all(db)
    .await?;
    let mut seasons = vec![];
    for r in rows {
        seasons.push(PlayerSeason {
            season: SeasonLine { id: r.season_id, name: r.season_name, kind: r.kind },
            team: TeamName { team_id: r.team_id, name: r.team_name },
            division: division_link(db, r.division_id).await?,
            standing: standing_of(db, r.division_id, r.season_team_id).await?,
        });
    }
    Ok(Some(PlayerPage {
        discord_username: profile.discord_username,
        in_game_name: profile.in_game_name,
        in_game_names: profile.history,
        seasons,
    }))
}
