//! Pages publiques de lecture (accueil, saisons, division, match) : aucune session requise, aucune donnée
//! non publique (jamais d'id Discord). Dates affichées dans le fuseau de l'organisation.

use std::collections::HashMap;

use askama::Template;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum_extra::extract::CookieJar;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ZonedDateTime};
use splat_core::Side;
use splat_db::legacy_claims::list_claims;
use splat_db::playoffs::bracket_state;
use splat_db::public::{
    DivisionSchedule, HomeSummary, MatchPage, PlayerPage, RosterPlayer, ScheduleMatch, SeasonPage, TeamEntry, TeamName, TeamPage,
    TeamRef, TournamentLine, division_schedule, home_summary, match_page, player_page, rosters, season_page, season_weeks,
    team_page, teams_by_division, teams_directory,
};
use splat_db::standings::{
    DivisionStandings, SeasonWithDivisions, StandingLine, division_standings, list_seasons_with_divisions, regular_standings,
};
use splat_db::{DivisionKind, LegacyClaimStatus, MatchStatus, PickbanKind, SeasonKind, SeasonStatus, Ts, WeekKind};
use uuid::Uuid;

use crate::auth::current_organization;
use crate::auth::get_user;
use crate::bracket::{self, Tree};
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
        WeekKind::Preseason => format!("Semaine {index} (pré-saison)"),
    }
}

/// `du lun. 12/01 au dim. 18/01`
pub(crate) fn week_period(starts_at: &Ts, ends_at: &Ts, tz: &TimeZone) -> String {
    format!("du {} au {}", fmt_date(starts_at, tz), fmt_date(ends_at, tz))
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

// ---------- Saison en résumé (accueil, liste des saisons, administration) ----------

/// Semaine régulière de la barre d'avancement.
pub struct ProgressWeek {
    pub(crate) label: String,
    /// `12/01 au 18/01`
    pub(crate) period: String,
    pub(crate) started: bool,
}

pub struct Progress {
    pub(crate) weeks: Vec<ProgressWeek>,
}

impl Progress {
    pub(crate) fn started(&self) -> usize {
        self.weeks.iter().filter(|w| w.started).count()
    }
    pub(crate) fn percent(&self) -> usize {
        crate::ui::percent(self.started(), self.weeks.len())
    }
}

pub struct DivisionTeams {
    pub(crate) id: Uuid,
    pub(crate) name: String,
    pub(crate) rank: i32,
    pub(crate) teams: Vec<TeamName>,
}

impl DivisionTeams {
    pub(crate) fn count(&self) -> String {
        format!("{} équipe{}", self.teams.len(), if self.teams.len() > 1 { "s" } else { "" })
    }
}

pub struct SeasonCard {
    pub(crate) id: Uuid,
    pub(crate) tournament: bool,
    pub(crate) name: String,
    pub(crate) status: SeasonStatus,
    /// Saison en cours seulement.
    pub(crate) progress: Option<Progress>,
    pub(crate) divisions: Vec<DivisionTeams>,
}

pub(crate) async fn season_cards(
    state: &AppState,
    seasons: Vec<SeasonWithDivisions>,
    tz: &TimeZone,
) -> Result<Vec<SeasonCard>, AppError> {
    let ids: Vec<Uuid> = seasons.iter().map(|s| s.id).collect();
    let mut teams = teams_by_division(&state.db, &ids).await?;
    let now = Timestamp::now();
    let day = |t: &Ts| zoned(t, tz).strftime("%d/%m").to_string();
    let mut cards = vec![];
    for s in seasons {
        let progress = if s.status == SeasonStatus::Running {
            let weeks = season_weeks(&state.db, s.id).await?.into_iter().filter(|w| w.kind == WeekKind::Regular);
            let weeks = weeks.map(|w| ProgressWeek {
                label: week_label(w.index, w.kind),
                period: format!("{} au {}", day(&w.starts_at), day(&w.ends_at)),
                started: w.starts_at.to_jiff() <= now,
            });
            Some(Progress { weeks: weeks.collect() }).filter(|p| !p.weeks.is_empty())
        } else {
            None
        };
        let divisions = s.divisions.into_iter().map(|d| DivisionTeams {
            teams: teams.remove(&d.id).unwrap_or_default(),
            id: d.id,
            name: d.name,
            rank: d.rank,
        });
        cards.push(SeasonCard {
            id: s.id,
            tournament: s.kind == SeasonKind::Tournament,
            name: s.name,
            status: s.status,
            progress,
            divisions: divisions.collect(),
        });
    }
    Ok(cards)
}

// ---------- Accueil ----------

#[derive(Template)]
#[template(path = "public/home.html")]
struct Home {
    user: Option<Viewer>,
    organization: String,
    summary: HomeSummary,
    /// Tournois et leur heure de début.
    tournaments: Vec<(TournamentLine, String)>,
    running: Option<SeasonCard>,
    /// Prochain match de la première division : (titre, semaine, match).
    next_match: Option<(String, String, ScheduleRow)>,
    /// Inscriptions : (fermées ?, date de fermeture automatique).
    closes: Option<(bool, String)>,
}

pub async fn home(State(state): State<AppState>, jar: CookieJar) -> Result<Html<String>, AppError> {
    let org = current_organization(&state).await?;
    let now = Timestamp::now();
    let mut summary = home_summary(&state.db, org.id, now).await?;
    let tz = TimeZone::get(&org.timezone).unwrap_or(TimeZone::UTC);
    let tournaments = std::mem::take(&mut summary.tournaments);
    let tournaments = tournaments.into_iter().map(|t| (fmt_datetime(&t.starts_at, &tz), t)).map(|(at, t)| (t, at)).collect();
    let closes_at = summary.registration.as_ref().and_then(|s| s.closes_at);
    let closes = closes_at.map(|at| (at <= now, fmt_datetime(&splat_db::ts(at), &tz)));
    let running = match &summary.running {
        Some(r) => {
            let mut seasons = list_seasons_with_divisions(&state.db, org.id).await?;
            seasons.retain(|s| s.id == r.id);
            season_cards(&state, seasons, &tz).await?.pop()
        }
        None => None,
    };
    let next_match = match running.as_ref().and_then(|s| s.divisions.first()) {
        Some(d) => division_schedule(&state.db, d.id).await?.and_then(|s| next_match(&d.name, s, now, &tz)),
        None => None,
    };
    let user = username(&state, &jar).await?;
    Ok(render(&Home { user, organization: org.name, summary, tournaments, running, next_match, closes }))
}

/// Premier match sans résultat d'une semaine non terminée.
fn next_match(
    division: &str,
    schedule: DivisionSchedule,
    now: Timestamp,
    tz: &TimeZone,
) -> Option<(String, String, ScheduleRow)> {
    let weeks = schedule.weeks.into_iter().filter(|w| w.ends_at.to_jiff() >= now);
    weeks.into_iter().find_map(|w| {
        let week = format!("{}, {}", week_label(w.index, w.kind), week_period(&w.starts_at, &w.ends_at, tz));
        let m = w.matches.into_iter().find(|m| m.score.is_none() && m.status != MatchStatus::NotPlayed)?;
        Some((format!("Prochain match : {division}"), week, schedule_row(m, tz)))
    })
}

// ---------- Saisons ----------

#[derive(Template)]
#[template(path = "public/seasons.html")]
struct Seasons {
    user: Option<Viewer>,
    crumbs: Vec<BreadcrumbItem>,
    seasons: Vec<SeasonCard>,
}

pub async fn seasons(State(state): State<AppState>, jar: CookieJar) -> Result<Html<String>, AppError> {
    let org = current_organization(&state).await?;
    let tz = TimeZone::get(&org.timezone).unwrap_or(TimeZone::UTC);
    let mut seasons = list_seasons_with_divisions(&state.db, org.id).await?;
    seasons.retain(|s| s.status != SeasonStatus::Draft);
    Ok(render(&Seasons {
        user: username(&state, &jar).await?,
        crumbs: vec![home_crumb(), BreadcrumbItem::current("Saisons")],
        seasons: season_cards(&state, seasons, &tz).await?,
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
    /// Début d'un tournoi.
    starts: Option<String>,
    divisions: Vec<DivisionView>,
    weeks: Vec<WeekView>,
    registered_teams: Option<Vec<TeamName>>,
    preseason: Option<Uuid>,
}

/// Un tournoi démarré n'a qu'une page, celle de son arbre.
pub async fn season(State(state): State<AppState>, jar: CookieJar, Path(id): Path<String>) -> Result<Response, AppError> {
    let id = parse_id(&id, "Saison")?;
    let (_, tz) = timezone(&state).await?;
    let SeasonPage { name, kind, status, mut divisions, weeks, registered_teams, preseason, starts_at, .. } =
        season_page(&state.db, id).await?.filter(|s| s.status != SeasonStatus::Draft).ok_or_else(|| not_found("Saison"))?;
    if kind == SeasonKind::Tournament
        && let Some(d) = divisions.pop()
        && status != SeasonStatus::Registration
    {
        return Ok(Redirect::to(&format!("/divisions/{}", d.id)).into_response());
    }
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
        .map(|w| WeekView { label: week_label(w.index, w.kind), period: week_period(&w.starts_at, &w.ends_at, &tz) })
        .collect();
    Ok(render(&Season {
        user: username(&state, &jar).await?,
        crumbs: vec![home_crumb(), BreadcrumbItem::link("Saisons", "/saisons"), BreadcrumbItem::current(name.clone())],
        name,
        status_label: status.label(),
        starts: starts_at.map(|t| fmt_datetime(&t, &tz)),
        divisions,
        weeks,
        registered_teams: if status == SeasonStatus::Registration { registered_teams } else { None },
        preseason,
    })
    .into_response())
}

// ---------- Division ----------

pub struct ScheduleRow {
    id: Uuid,
    team_a: String,
    team_a_id: Uuid,
    team_b: String,
    team_b_id: Uuid,
    /// `None` : pas encore planifié.
    when: Option<String>,
    score: String,
    status: MatchStatus,
    postponed: bool,
    free: bool,
}

struct ScheduleWeekView {
    label: String,
    period: String,
    current: bool,
    rows: Vec<ScheduleRow>,
    /// Équipe au repos (pré-saison).
    rest: Option<TeamRef>,
}

/// Ligne de classement avec son rang en `i32` (attendu par `rank_badge`).
struct RankedLine {
    rank: i32,
    line: StandingLine,
}

struct FinalLine {
    rank: i32,
    team: String,
    team_id: Uuid,
    outcome: String,
}

#[derive(Template)]
#[template(path = "public/division.html")]
struct Division {
    user: Option<Viewer>,
    /// Un tableau seul : ni phase régulière, ni calendrier.
    tournament: bool,
    /// Tour en cours d'un tournoi commencé.
    progress: Option<String>,
    crumbs: Vec<BreadcrumbItem>,
    standings: DivisionStandings,
    rows: Vec<RankedLine>,
    /// Classement repris tel quel d'une saison passée : colonnes nuls et forfaits en plus.
    historical: bool,
    /// Phase régulière, rattrapage et départage : les playoffs sont dans l'arbre.
    weeks: Vec<ScheduleWeekView>,
    playoffs: Option<Tree>,
    regular_caption: &'static str,
    final_caption: &'static str,
    /// Classement de la division une fois les playoffs commencés : (rang, équipe, parcours) ; vide sinon.
    final_rows: Vec<FinalLine>,
    /// Dans l'ordre du classement ; vide si aucune équipe n'a de joueur connu.
    rosters: Vec<RosterView>,
}

fn schedule_row(m: ScheduleMatch, tz: &TimeZone) -> ScheduleRow {
    ScheduleRow {
        id: m.id,
        team_a: m.team_a.name,
        team_a_id: m.team_a.team_id,
        team_b: m.team_b.name,
        team_b_id: m.team_b.team_id,
        when: m.scheduled_at.map(|t| fmt_datetime(&t, tz)),
        score: m.score.map(|s| format!("{} – {}", s.a, s.b)).unwrap_or_else(|| "–".into()),
        status: m.status,
        postponed: m.postponed,
        free: m.free,
    }
}

fn schedule_weeks(schedule: DivisionSchedule, tz: &TimeZone) -> Vec<ScheduleWeekView> {
    let now = Timestamp::now();
    schedule
        .weeks
        .into_iter()
        .map(|w| ScheduleWeekView {
            label: week_label(w.index, w.kind),
            period: week_period(&w.starts_at, &w.ends_at, tz),
            current: w.starts_at.to_jiff() <= now && now <= w.ends_at.to_jiff(),
            rows: w.matches.into_iter().map(|m| schedule_row(m, tz)).collect(),
            rest: w.rest,
        })
        .collect()
}

pub async fn division(State(state): State<AppState>, jar: CookieJar, Path(id): Path<String>) -> Result<Html<String>, AppError> {
    let id = parse_id(&id, "Division")?;
    let (_, tz) = timezone(&state).await?;
    let mut schedule = division_schedule(&state.db, id).await?.ok_or_else(|| not_found("Division"))?;
    // Le conteneur de pré-saison est une ligne de `divisions` : même URL, page dédiée.
    if schedule.kind == DivisionKind::Preseason {
        return preseason(&state, &jar, schedule, &tz).await;
    }
    let mut standings = regular_standings(&state.db, id)
        .await?
        .filter(|s| s.division.season_status != SeasonStatus::Draft)
        .ok_or_else(|| not_found("Division"))?;
    let rows = std::mem::take(&mut standings.rows);
    let mut players = rosters(&state.db, &rows.iter().map(|l| l.row.team_id).collect::<Vec<_>>()).await?;
    let any = !players.is_empty();
    let tournament = schedule.season_kind == SeasonKind::Tournament;
    let (mut playoffs, mut final_rows) = (None, vec![]);
    let mut progress = None;
    if let Some(b) = bracket_state(&state.db, id).await? {
        let begun = schedule.weeks.first().is_some_and(|w| w.starts_at.to_jiff() <= Timestamp::now());
        progress = bracket::progress(&b).filter(|_| tournament && begun);
        let teams = (rows.iter())
            .map(|l| {
                let season_team_id = l.row.team_id;
                (season_team_id, TeamRef { season_team_id, team_id: l.team_id, name: l.team_name.clone() })
            })
            .collect();
        playoffs = Some(bracket::tree(&b, &teams, &schedule.weeks, &tz, tournament));
        let last = division_standings(&state.db, id).await?.ok_or_else(|| not_found("Division"))?;
        final_rows = (last.rows.into_iter().zip(last.outcomes))
            .map(|(l, o)| FinalLine {
                rank: l.row.rank as i32,
                team: l.team_name,
                team_id: l.team_id,
                outcome: bracket::outcome_label(o, &b.bracket, tournament),
            })
            .collect();
        schedule.weeks.retain(|w| w.kind != WeekKind::Playoff);
    }
    let rosters = rows
        .iter()
        .filter(|_| any)
        .map(|l| RosterView {
            team: l.team_name.clone(),
            team_id: l.team_id,
            players: players.remove(&l.row.team_id).unwrap_or_default(),
        })
        .collect();
    Ok(render(&Division {
        user: username(&state, &jar).await?,
        crumbs: vec![
            home_crumb(),
            if tournament {
                BreadcrumbItem::link("Saisons", "/saisons")
            } else {
                BreadcrumbItem::link(standings.division.season_name.clone(), format!("/saisons/{}", schedule.season_id))
            },
            BreadcrumbItem::current(if tournament { &standings.division.season_name } else { &standings.division.name }),
        ],
        tournament,
        progress,
        historical: rows.iter().any(|l| l.historical.is_some()),
        rows: rows.into_iter().map(|line| RankedLine { rank: line.row.rank as i32, line }).collect(),
        standings,
        weeks: schedule_weeks(schedule, &tz),
        regular_caption: if playoffs.is_some() { "Classement de la phase régulière" } else { "Classement" },
        final_caption: if tournament { "Classement" } else { "Classement de la division" },
        playoffs,
        final_rows,
        rosters,
    }))
}

// ---------- Pré-saison ----------

/// Matchs publiés, équipe au repos, matchs libres et résultats. Aucun classement (SPEC §16).
#[derive(Template)]
#[template(path = "public/preseason.html")]
struct Preseason {
    user: Option<Viewer>,
    crumbs: Vec<BreadcrumbItem>,
    season_name: String,
    weeks: Vec<ScheduleWeekView>,
}

async fn preseason(
    state: &AppState,
    jar: &CookieJar,
    schedule: DivisionSchedule,
    tz: &TimeZone,
) -> Result<Html<String>, AppError> {
    let season_name = schedule.season_name.clone();
    Ok(render(&Preseason {
        user: username(state, jar).await?,
        crumbs: vec![
            home_crumb(),
            BreadcrumbItem::link(season_name.clone(), format!("/saisons/{}", schedule.season_id)),
            BreadcrumbItem::current("Pré-saison"),
        ],
        season_name,
        weeks: schedule_weeks(schedule, tz),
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
    players: Vec<RosterPlayer>,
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
    let roster = |t: &splat_db::public::TeamRef, r: &[RosterPlayer]| RosterView {
        team: t.name.clone(),
        team_id: t.team_id,
        players: r.to_vec(),
    };
    let tournament = m.season.kind == SeasonKind::Tournament;
    let week = |w: &splat_db::public::WeekRef| {
        if tournament { format!("Tour {}", w.index) } else { week_label(w.index, w.kind) }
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
        crumbs: if tournament {
            let season = BreadcrumbItem::link(m.season.name.clone(), format!("/divisions/{}", m.division.id));
            vec![home_crumb(), season, BreadcrumbItem::current("Match")]
        } else {
            vec![
                home_crumb(),
                BreadcrumbItem::link(m.season.name.clone(), format!("/saisons/{}", m.season.id)),
                BreadcrumbItem::link(m.division.name.clone(), format!("/divisions/{}", m.division.id)),
                BreadcrumbItem::current("Match"),
            ]
        },
        title: format!("{} contre {}", m.team_a.name, m.team_b.name),
        subtitle: if tournament { m.season.name.clone() } else { format!("{}, {}", m.division.name, m.season.name) },
        team_a: m.team_a.name.clone(),
        team_b: m.team_b.name.clone(),
        status: match_status_label(m.status),
        when: m.scheduled_at.map(|t| fmt_datetime(&t, &tz)).unwrap_or_else(|| "à planifier".into()),
        score: m.score.map(|s| (s.a, s.b)),
        week: week(&m.week),
        original_week: week(&m.original_week),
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
    /// Demandes « C'était moi » du visiteur connecté : ancien joueur → statut.
    claims: HashMap<i32, LegacyClaimStatus>,
}

impl Team {
    /// Joueurs qui n'ont pas quitté l'équipe, ceux de l'ancienne plateforme compris.
    fn active(&self, s: &splat_db::public::TeamSeason) -> usize {
        s.roster.iter().filter(|p| p.left_at.is_none()).count() + s.legacy_roster.len()
    }
}

pub async fn team(State(state): State<AppState>, jar: CookieJar, Path(id): Path<String>) -> Result<Html<String>, AppError> {
    let id = parse_id(&id, "Équipe")?;
    let t = team_page(&state.db, id).await?.ok_or_else(|| not_found("Équipe"))?;
    let user = username(&state, &jar).await?;
    let claims = match &user {
        Some(u) => {
            let org = current_organization(&state).await?;
            list_claims(&state.db, org.id, Some(u.id)).await?.into_iter().map(|c| (c.legacy_player_id, c.status)).collect()
        }
        None => HashMap::new(),
    };
    Ok(render(&Team {
        user,
        claims,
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
