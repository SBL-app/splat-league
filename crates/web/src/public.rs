//! Pages publiques de lecture (accueil, saisons, division, match) : aucune session requise, aucune donnée
//! non publique (jamais d'id Discord). Dates affichées dans le fuseau de l'organisation.

use askama::Template;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Html;
use axum_extra::extract::CookieJar;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ZonedDateTime};
use splat_core::Side;
use splat_db::public::{
    HomeSummary, MatchPage, PlayerPage, PreseasonStandings, ScheduleMatch, SeasonPage, SwissLine, TeamEntry, TeamName, TeamPage,
    TeamRef, division_schedule, home_summary, match_page, player_page, preseason_page, season_page, team_page, teams_directory,
};
use splat_db::standings::{
    DivisionStandings, SeasonWithDivisions, StandingLine, division_standings, list_seasons_with_divisions,
};
use splat_db::{MatchStatus, PickbanKind, SeasonStatus, Ts, WeekKind};
use uuid::Uuid;

use crate::auth::current_organization;
use crate::auth::get_user;
use crate::match_postpone::{self, PostponeSection};
use crate::match_score::{self, ScoreFlash, ScoreSection};
use crate::match_slots::{self, Flash, SlotsSection};
use crate::pages::{Viewer, username, viewer_of};
use crate::ui::BreadcrumbItem;
use crate::{AppError, AppState, render};

fn not_found(what: &str) -> AppError {
    AppError::status(StatusCode::NOT_FOUND, format!("{what} introuvable"))
}

/// Id d'URL invalide ou inconnu : même 404.
fn parse_id(id: &str, what: &str) -> Result<Uuid, AppError> {
    id.parse().map_err(|_| not_found(what))
}

pub(crate) fn zoned(t: &Ts, tz: &TimeZone) -> ZonedDateTime {
    t.to_jiff().to_zoned_datetime(tz.clone())
}

/// `lun. 12/01`
pub(crate) fn fmt_date(t: &Ts, tz: &TimeZone) -> String {
    use jiff::civil::Weekday::*;
    let z = zoned(t, tz);
    let d = match z.weekday() {
        Monday => "lun.",
        Tuesday => "mar.",
        Wednesday => "mer.",
        Thursday => "jeu.",
        Friday => "ven.",
        Saturday => "sam.",
        Sunday => "dim.",
    };
    format!("{d} {:02}/{:02}", z.day(), z.month())
}

/// `lun. 12/01 à 21:00`
pub(crate) fn fmt_datetime(t: &Ts, tz: &TimeZone) -> String {
    let z = zoned(t, tz);
    format!("{} à {:02}:{:02}", fmt_date(t, tz), z.hour(), z.minute())
}

pub fn match_status_label(s: MatchStatus) -> &'static str {
    match s {
        MatchStatus::Unscheduled => "à planifier",
        MatchStatus::Scheduled => "planifié",
        MatchStatus::InProgress => "en cours",
        MatchStatus::AwaitingValidation => "en attente de validation",
        MatchStatus::Validated => "validé",
        MatchStatus::Disputed => "contesté",
        MatchStatus::StaffDecision => "décision du staff",
        MatchStatus::Forfeit => "forfait",
        MatchStatus::NotPlayed => "non joué",
    }
}

fn week_label(index: i32, kind: WeekKind) -> String {
    match kind {
        WeekKind::Regular => format!("Semaine {index}"),
        WeekKind::Catchup => format!("Semaine {index} (rattrapage)"),
        WeekKind::Tiebreak => format!("Semaine {index} (départage)"),
        WeekKind::Playoff => format!("Semaine {index} (playoffs)"),
        WeekKind::Preseason => format!("Ronde {index} (pré-saison)"),
    }
}

fn stage_label(id: &str) -> String {
    splat_core::splatoon::stage_name(id).unwrap_or(id).to_string()
}

async fn timezone(state: &AppState) -> Result<(String, TimeZone), AppError> {
    let org = current_organization(state).await?;
    let tz = TimeZone::get(&org.timezone).unwrap_or(TimeZone::UTC);
    Ok((org.name, tz))
}

fn home_crumb() -> BreadcrumbItem {
    BreadcrumbItem::link("Accueil", "/")
}

// ---------- Accueil ----------

#[derive(Template)]
#[template(path = "public/home.html")]
struct Home {
    user: Option<Viewer>,
    organization: String,
    summary: HomeSummary,
}

pub async fn home(State(state): State<AppState>, jar: CookieJar) -> Result<Html<String>, AppError> {
    let org = current_organization(&state).await?;
    let summary = home_summary(&state.db, org.id, Timestamp::now()).await?;
    Ok(render(&Home { user: username(&state, &jar).await?, organization: org.name, summary }))
}

// ---------- Saisons ----------

#[derive(Template)]
#[template(path = "public/seasons.html")]
struct Seasons {
    user: Option<Viewer>,
    crumbs: Vec<BreadcrumbItem>,
    seasons: Vec<(SeasonWithDivisions, &'static str)>,
}

pub async fn seasons(State(state): State<AppState>, jar: CookieJar) -> Result<Html<String>, AppError> {
    let org = current_organization(&state).await?;
    let seasons = list_seasons_with_divisions(&state.db, org.id)
        .await?
        .into_iter()
        .filter(|s| s.status != SeasonStatus::Draft)
        .map(|s| (s.status.label(), s))
        .map(|(l, s)| (s, l));
    Ok(render(&Seasons {
        user: username(&state, &jar).await?,
        crumbs: vec![home_crumb(), BreadcrumbItem::current("Saisons")],
        seasons: seasons.collect(),
    }))
}

struct PodiumLine {
    rank: i32,
    team: String,
    team_id: Uuid,
    points: i32,
}

struct DivisionView {
    id: Uuid,
    name: String,
    podium: Vec<PodiumLine>,
}

struct WeekView {
    label: String,
    period: String,
}

#[derive(Template)]
#[template(path = "public/season.html")]
struct Season {
    user: Option<Viewer>,
    crumbs: Vec<BreadcrumbItem>,
    name: String,
    status_label: &'static str,
    divisions: Vec<DivisionView>,
    weeks: Vec<WeekView>,
    registered_teams: Option<Vec<TeamName>>,
    preseason: Option<Uuid>,
}

pub async fn season(State(state): State<AppState>, jar: CookieJar, Path(id): Path<String>) -> Result<Html<String>, AppError> {
    let id = parse_id(&id, "Saison")?;
    let (_, tz) = timezone(&state).await?;
    let SeasonPage { name, status, divisions, weeks, registered_teams, preseason, .. } =
        season_page(&state.db, id).await?.filter(|s| s.status != SeasonStatus::Draft).ok_or_else(|| not_found("Saison"))?;
    let divisions = divisions
        .into_iter()
        .map(|d| DivisionView {
            id: d.id,
            name: d.name,
            podium: d
                .top
                .into_iter()
                .map(|l| PodiumLine { rank: l.row.rank as i32, team: l.team_name, team_id: l.team_id, points: l.row.points })
                .collect(),
        })
        .collect();
    let weeks = weeks
        .into_iter()
        .map(|w| WeekView {
            label: week_label(w.index, w.kind),
            period: format!("du {} au {}", fmt_date(&w.starts_at, &tz), fmt_date(&w.ends_at, &tz)),
        })
        .collect();
    Ok(render(&Season {
        user: username(&state, &jar).await?,
        crumbs: vec![home_crumb(), BreadcrumbItem::link("Saisons", "/saisons"), BreadcrumbItem::current(name.clone())],
        name,
        status_label: status.label(),
        divisions,
        weeks,
        registered_teams: if status == SeasonStatus::Registration { registered_teams } else { None },
        preseason,
    }))
}

// ---------- Division ----------

struct ScheduleRow {
    id: Uuid,
    team_a: String,
    team_a_id: Uuid,
    team_b: String,
    team_b_id: Uuid,
    when: String,
    score: String,
    status: &'static str,
    match_status: MatchStatus,
    postponed: bool,
}

struct ScheduleWeekView {
    label: String,
    period: String,
    current: bool,
    rows: Vec<ScheduleRow>,
}

/// Ligne de classement avec son rang en `i32` (attendu par `rank_badge`).
struct RankedLine {
    rank: i32,
    line: StandingLine,
}

#[derive(Template)]
#[template(path = "public/division.html")]
struct Division {
    user: Option<Viewer>,
    crumbs: Vec<BreadcrumbItem>,
    standings: DivisionStandings,
    rows: Vec<RankedLine>,
    weeks: Vec<ScheduleWeekView>,
}

fn schedule_row(m: ScheduleMatch, tz: &TimeZone) -> ScheduleRow {
    ScheduleRow {
        id: m.id,
        team_a: m.team_a.name,
        team_a_id: m.team_a.team_id,
        team_b: m.team_b.name,
        team_b_id: m.team_b.team_id,
        when: m.scheduled_at.map(|t| fmt_datetime(&t, tz)).unwrap_or_else(|| "à planifier".into()),
        score: m.score.map(|s| format!("{} – {}", s.a, s.b)).unwrap_or_else(|| "–".into()),
        status: match_status_label(m.status),
        match_status: m.status,
        postponed: m.postponed,
    }
}

pub async fn division(State(state): State<AppState>, jar: CookieJar, Path(id): Path<String>) -> Result<Html<String>, AppError> {
    let id = parse_id(&id, "Division")?;
    let (_, tz) = timezone(&state).await?;
    // Le conteneur de pré-saison est une ligne de `divisions` : même URL, page dédiée.
    if let Some(p) = preseason_page(&state.db, id).await? {
        return preseason(&state, &jar, id, p, &tz).await;
    }
    let mut standings = division_standings(&state.db, id)
        .await?
        .filter(|s| s.division.season_status != SeasonStatus::Draft)
        .ok_or_else(|| not_found("Division"))?;
    let rows = std::mem::take(&mut standings.rows);
    let schedule = division_schedule(&state.db, id).await?.ok_or_else(|| not_found("Division"))?;
    let now = Timestamp::now();
    let weeks = schedule
        .weeks
        .into_iter()
        .map(|w| ScheduleWeekView {
            label: week_label(w.index, w.kind),
            period: format!("du {} au {}", fmt_date(&w.starts_at, &tz), fmt_date(&w.ends_at, &tz)),
            current: w.starts_at.to_jiff() <= now && now <= w.ends_at.to_jiff(),
            rows: w.matches.into_iter().map(|m| schedule_row(m, &tz)).collect(),
        })
        .collect();
    Ok(render(&Division {
        user: username(&state, &jar).await?,
        crumbs: vec![
            home_crumb(),
            BreadcrumbItem::link(standings.division.season_name.clone(), format!("/saisons/{}", schedule.season_id)),
            BreadcrumbItem::current(standings.division.name.clone()),
        ],
        rows: rows.into_iter().map(|line| RankedLine { rank: line.row.rank as i32, line }).collect(),
        standings,
        weeks,
    }))
}

// ---------- Pré-saison ----------

struct SwissRow {
    rank: i32,
    line: SwissLine,
    not_played: usize,
}

struct RoundView {
    label: String,
    period: String,
    current: bool,
    rows: Vec<ScheduleRow>,
    bye: Option<TeamRef>,
}

#[derive(Template)]
#[template(path = "public/preseason.html")]
struct Preseason {
    user: Option<Viewer>,
    crumbs: Vec<BreadcrumbItem>,
    season_name: String,
    rows: Vec<SwissRow>,
    rounds: Vec<RoundView>,
}

async fn preseason(
    state: &AppState,
    jar: &CookieJar,
    id: Uuid,
    p: PreseasonStandings,
    tz: &TimeZone,
) -> Result<Html<String>, AppError> {
    let schedule = division_schedule(&state.db, id).await?.ok_or_else(|| not_found("Pré-saison"))?;
    let not_played = |st: Uuid| {
        schedule
            .weeks
            .iter()
            .flat_map(|w| &w.matches)
            .filter(|m| m.status == MatchStatus::NotPlayed && (m.team_a.season_team_id == st || m.team_b.season_team_id == st))
            .count()
    };
    let rows = p
        .rows
        .into_iter()
        .map(|line| SwissRow { rank: line.row.rank as i32, not_played: not_played(line.row.team_id), line })
        .collect();
    let now = Timestamp::now();
    let rounds = schedule
        .weeks
        .into_iter()
        .map(|w| RoundView {
            label: format!("Ronde {}", w.index),
            period: format!("du {} au {}", fmt_date(&w.starts_at, tz), fmt_date(&w.ends_at, tz)),
            current: w.starts_at.to_jiff() <= now && now <= w.ends_at.to_jiff(),
            rows: w.matches.into_iter().map(|m| schedule_row(m, tz)).collect(),
            bye: w.bye,
        })
        .collect();
    Ok(render(&Preseason {
        user: username(state, jar).await?,
        crumbs: vec![
            home_crumb(),
            BreadcrumbItem::link(p.season_name.clone(), format!("/saisons/{}", p.season_id)),
            BreadcrumbItem::current("Pré-saison"),
        ],
        season_name: p.season_name,
        rows,
        rounds,
    }))
}

// ---------- Match ----------

struct GameView {
    number: i32,
    mode: &'static str,
    stage: String,
    winner: String,
    pickban: bool,
}

struct PickbanView {
    game: i32,
    kind: &'static str,
    team: String,
    stage: String,
}

struct RosterView {
    team: String,
    team_id: Uuid,
    players: Vec<(Uuid, String, bool)>,
}

#[derive(Template)]
#[template(path = "public/match.html")]
struct MatchDetail {
    user: Option<Viewer>,
    crumbs: Vec<BreadcrumbItem>,
    title: String,
    subtitle: String,
    m: MatchPage,
    team_a: String,
    team_b: String,
    status: &'static str,
    when: String,
    score: Option<(i32, i32)>,
    week: String,
    original_week: String,
    games: Vec<GameView>,
    pickban: Vec<PickbanView>,
    rosters: Vec<RosterView>,
    slots: Option<SlotsSection>,
    postpone: Option<PostponeSection>,
    score_section: Option<ScoreSection>,
}

pub async fn match_detail(
    State(state): State<AppState>,
    jar: CookieJar,
    Path(id): Path<String>,
) -> Result<Html<String>, AppError> {
    match_page_html(&state, &jar, &id, None, None, None).await
}

/// Page du match, avec l'erreur d'un formulaire (créneaux, report ou score) le cas échéant (réaffichage après un refus).
pub(crate) async fn match_page_html(
    state: &AppState,
    jar: &CookieJar,
    id: &str,
    flash: Option<Flash>,
    postpone_error: Option<String>,
    score_flash: Option<ScoreFlash>,
) -> Result<Html<String>, AppError> {
    let id = parse_id(id, "Match")?;
    let (_, tz) = timezone(state).await?;
    let m = match_page(&state.db, id).await?.ok_or_else(|| not_found("Match"))?;
    let team = |s: Side| if s == Side::A { m.team_a.name.clone() } else { m.team_b.name.clone() };
    let roster = |t: &splat_db::public::TeamRef, r: &[splat_db::teams::RosterMember]| RosterView {
        team: t.name.clone(),
        team_id: t.team_id,
        players: r
            .iter()
            .map(|p| (p.user_id, p.in_game_name.clone().unwrap_or_else(|| p.discord_username.clone()), p.is_captain))
            .collect(),
    };
    let viewer = get_user(state, jar).await?;
    let slots = match_slots::section(state, viewer.as_ref(), &m, &tz, flash).await?;
    let postpone = match_postpone::section(state, viewer.as_ref(), &m, postpone_error).await?;
    let score_section = match_score::section(state, viewer.as_ref(), &m, &tz, score_flash).await?;
    let view = MatchDetail {
        user: match viewer {
            Some(u) => Some(viewer_of(state, u).await?),
            None => None,
        },
        slots,
        postpone,
        score_section,
        crumbs: vec![
            home_crumb(),
            BreadcrumbItem::link(m.season.name.clone(), format!("/saisons/{}", m.season.id)),
            BreadcrumbItem::link(m.division.name.clone(), format!("/divisions/{}", m.division.id)),
            BreadcrumbItem::current("Match"),
        ],
        title: format!("{} contre {}", m.team_a.name, m.team_b.name),
        subtitle: format!("{} – {}", m.division.name, m.season.name),
        team_a: m.team_a.name.clone(),
        team_b: m.team_b.name.clone(),
        status: match_status_label(m.status),
        when: m.scheduled_at.map(|t| fmt_datetime(&t, &tz)).unwrap_or_else(|| "à planifier".into()),
        score: m.score.map(|s| (s.a, s.b)),
        week: week_label(m.week.index, m.week.kind),
        original_week: week_label(m.original_week.index, m.original_week.kind),
        games: m
            .games
            .iter()
            .map(|g| GameView {
                number: g.game.number,
                mode: g.game.mode.name(),
                stage: stage_label(&g.game.stage),
                winner: team(g.game.winner),
                pickban: g.is_pickban,
            })
            .collect(),
        pickban: m
            .pickban
            .iter()
            .map(|p| PickbanView {
                game: p.game_number,
                kind: if p.kind == PickbanKind::Ban { "Ban" } else { "Pick" },
                team: team(p.side),
                stage: match (&p.stage, p.timed_out) {
                    (Some(s), _) => stage_label(s),
                    (None, true) => "délai dépassé".into(),
                    (None, false) => "–".into(),
                },
            })
            .collect(),
        rosters: vec![roster(&m.team_a, &m.roster_a), roster(&m.team_b, &m.roster_b)],
        m,
    };
    Ok(render(&view))
}

// ---------- Équipes ----------

#[derive(Template)]
#[template(path = "public/teams.html")]
struct Teams {
    user: Option<Viewer>,
    crumbs: Vec<BreadcrumbItem>,
    q: String,
    teams: Vec<TeamEntry>,
}

#[derive(serde::Deserialize)]
pub struct TeamsQuery {
    q: Option<String>,
}

/// Minuscules et sans accents courants, pour comparer « Éclair » et « eclair ».
fn fold(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .map(|c| match c {
            'à' | 'â' | 'ä' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'î' | 'ï' => 'i',
            'ô' | 'ö' => 'o',
            'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            c => c,
        })
        .collect()
}

pub async fn teams(
    State(state): State<AppState>,
    jar: CookieJar,
    Query(query): Query<TeamsQuery>,
) -> Result<Html<String>, AppError> {
    let org = current_organization(&state).await?;
    let q = query.q.unwrap_or_default().trim().to_string();
    let needle = fold(&q);
    let teams = teams_directory(&state.db, org.id).await?.into_iter().filter(|t| fold(&t.name).contains(&needle)).collect();
    Ok(render(&Teams {
        user: username(&state, &jar).await?,
        crumbs: vec![home_crumb(), BreadcrumbItem::current("Équipes")],
        q,
        teams,
    }))
}

#[derive(Template)]
#[template(path = "public/team.html")]
struct Team {
    user: Option<Viewer>,
    crumbs: Vec<BreadcrumbItem>,
    t: TeamPage,
}

pub async fn team(State(state): State<AppState>, jar: CookieJar, Path(id): Path<String>) -> Result<Html<String>, AppError> {
    let id = parse_id(&id, "Équipe")?;
    let t = team_page(&state.db, id).await?.ok_or_else(|| not_found("Équipe"))?;
    Ok(render(&Team {
        user: username(&state, &jar).await?,
        crumbs: vec![home_crumb(), BreadcrumbItem::link("Équipes", "/equipes"), BreadcrumbItem::current(t.name.clone())],
        t,
    }))
}

// ---------- Joueur ----------

#[derive(Template)]
#[template(path = "public/player.html")]
struct Player {
    user: Option<Viewer>,
    crumbs: Vec<BreadcrumbItem>,
    p: PlayerPage,
    /// (pseudo, depuis)
    history: Vec<(String, String)>,
}

pub async fn player(State(state): State<AppState>, jar: CookieJar, Path(id): Path<String>) -> Result<Html<String>, AppError> {
    let id = parse_id(&id, "Joueur")?;
    let (_, tz) = timezone(&state).await?;
    let p = player_page(&state.db, id).await?.ok_or_else(|| not_found("Joueur"))?;
    let history = p.in_game_names.iter().map(|h| (h.name.clone(), fmt_date(&h.valid_from, &tz))).collect();
    Ok(render(&Player {
        user: username(&state, &jar).await?,
        crumbs: vec![
            home_crumb(),
            BreadcrumbItem::link("Équipes", "/equipes"),
            BreadcrumbItem::current(p.discord_username.clone()),
        ],
        p,
        history,
    }))
}
