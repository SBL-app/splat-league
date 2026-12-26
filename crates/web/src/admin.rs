//! Back-office `/admin` : réglages, saisons, divisions, référents, calendrier. Handlers minces : tout passe par `splat_db`.

use askama::Template;
use axum::Form;
use axum::extract::{OriginalUri, Path, Query, State};
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Redirect, Response};
use axum_extra::extract::CookieJar;
use serde::Deserialize;
use splat_core::playoffs::{Bracket, PLAYOFF_SIZES, PickbanFrom, PlayoffConfig, PlayoffFormat, TOURNAMENT_MIN};
use splat_core::splatoon::{Mode, STAGES};
use splat_db::admin::{self, DivisionOverview, OrganizationSettingsPatch, SeasonOverview};
use splat_db::playoffs::{self, PlayoffsStatus};
use splat_db::preseason::{self, PreseasonConfig};
use splat_db::standings::{SeasonWithDivisions, list_seasons_with_divisions};
use splat_db::teams;
use splat_db::tournament::{self, TournamentSettings, TournamentSetup};
use splat_db::week_config::{self, WeekConfig, WeekConfigState, WeekPool};
use splat_db::{DivisionKind, Error, League, PlayoffsError, SeasonKind, SeasonStatus, UserRef, WeekKind, season};
use uuid::Uuid;

use crate::auth::{Role, current_organization, require_role};
use crate::match_slots::{input_value, local_to_timestamp};
use crate::pages::{Viewer, viewer_of};
use crate::public::{SeasonCard, season_cards};
use crate::team::site_url;
use crate::{AppError, AppState, render};

/// Erreur métier du service → message affichable ; introuvable → 404 ; erreur SQL → 500.
pub(crate) fn svc<T>(r: splat_db::Result<T>) -> Result<Result<T, String>, AppError> {
    match r {
        Ok(v) => Ok(Ok(v)),
        Err(Error::Sqlx(e)) => Err(e.into()),
        Err(e @ (Error::SeasonNotFound | Error::DivisionNotFound | Error::LeagueNotFound | Error::OrganizationNotFound)) => {
            Err(AppError::status(StatusCode::NOT_FOUND, e.to_string()))
        }
        Err(e) => Ok(Err(e.to_string())),
    }
}

pub(crate) fn uuid(raw: &str) -> Result<Uuid, AppError> {
    raw.parse().map_err(|_| AppError::status(StatusCode::NOT_FOUND, "Page introuvable"))
}

/// Page GET parente d'une route POST : cible du retour après relecture silencieuse des rôles
/// (une route POST seule renverrait 405 au retour de Discord). Garde les `n` premiers segments.
pub(crate) fn parent(uri: &Uri, n: usize) -> Uri {
    let path: Vec<&str> = uri.path().split('/').take(n + 1).collect();
    path.join("/").parse().expect("chemin valide")
}

pub(crate) fn page(status: StatusCode, t: &impl Template) -> Response {
    (status, render(t)).into_response()
}

// ---------- /admin ----------

#[derive(Template)]
#[template(path = "admin/index.html")]
struct Index {
    user: Option<Viewer>,
    is_admin: bool,
    seasons: Vec<SeasonCard>,
}

pub async fn index(State(state): State<AppState>, jar: CookieJar, OriginalUri(uri): OriginalUri) -> Result<Response, AppError> {
    let user = require_role(&state, &jar, &uri, Role::Staff).await?;
    let org = current_organization(&state).await?;
    let tz = jiff::tz::TimeZone::get(&org.timezone).unwrap_or(jiff::tz::TimeZone::UTC);
    let mut seasons = list_seasons_with_divisions(&state.db, org.id).await?;
    seasons.retain(|s| matches!(s.status, SeasonStatus::Registration | SeasonStatus::Running));
    let seasons = season_cards(&state, seasons, &tz).await?;
    Ok(page(StatusCode::OK, &Index { user: Some(viewer_of(&state, user.clone()).await?), is_admin: user.roles.admin, seasons }))
}

// ---------- /admin/organisation ----------

#[derive(Template)]
#[template(path = "admin/organisation.html")]
struct OrganisationPage {
    user: Option<Viewer>,
    form: OrgForm,
    timezones: Vec<String>,
    error: Option<String>,
    saved: bool,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct OrgForm {
    name: String,
    timezone: String,
    pickban_timeout_sec: String,
    admin_role_id: String,
    staff_role_id: String,
    staff_channel_id: String,
}

fn timezones() -> Vec<String> {
    let mut v: Vec<String> = jiff::tz::db().available().map(|n| n.as_str().to_string()).collect();
    v.sort();
    v
}

fn id_patch(raw: &str) -> Option<Option<String>> {
    let raw = raw.trim();
    Some((!raw.is_empty()).then(|| raw.to_string()))
}

pub async fn organisation(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Query(q): Query<SavedQuery>,
) -> Result<Response, AppError> {
    let user = require_role(&state, &jar, &uri, Role::Admin).await?;
    let o = admin::organization_settings(&state.db, current_organization(&state).await?.id).await?;
    let form = OrgForm {
        name: o.name,
        timezone: o.timezone,
        pickban_timeout_sec: o.pickban_timeout_sec.to_string(),
        admin_role_id: o.admin_role_id.unwrap_or_default(),
        staff_role_id: o.staff_role_id.unwrap_or_default(),
        staff_channel_id: o.staff_channel_id.unwrap_or_default(),
    };
    let t = OrganisationPage {
        user: Some(viewer_of(&state, user.clone()).await?),
        form,
        timezones: timezones(),
        error: None,
        saved: q.saved.is_some(),
    };
    Ok(page(StatusCode::OK, &t))
}

#[derive(Deserialize)]
pub struct SavedQuery {
    saved: Option<String>,
}

pub async fn organisation_post(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Form(form): Form<OrgForm>,
) -> Result<Response, AppError> {
    let user = require_role(&state, &jar, &uri, Role::Admin).await?;
    let org = current_organization(&state).await?;
    let error = match form.pickban_timeout_sec.trim().parse::<i32>() {
        Err(_) => "Le délai de pick/ban doit être un nombre entier de secondes.".to_string(),
        Ok(timeout) => {
            let patch = OrganizationSettingsPatch {
                name: Some(form.name.clone()),
                timezone: Some(form.timezone.clone()),
                pickban_timeout_sec: Some(timeout),
                admin_role_id: id_patch(&form.admin_role_id),
                staff_role_id: id_patch(&form.staff_role_id),
                staff_channel_id: id_patch(&form.staff_channel_id),
            };
            match svc(admin::update_organization_settings(&state.db, org.id, patch).await)? {
                Ok(_) => return Ok(Redirect::to("/admin/organisation?saved=1").into_response()),
                Err(msg) => msg,
            }
        }
    };
    let t = OrganisationPage {
        user: Some(viewer_of(&state, user.clone()).await?),
        form,
        timezones: timezones(),
        error: Some(error),
        saved: false,
    };
    Ok(page(StatusCode::BAD_REQUEST, &t))
}

// ---------- /admin/saisons ----------

#[derive(Template)]
#[template(path = "admin/saisons.html")]
struct SaisonsPage {
    user: Option<Viewer>,
    leagues: Vec<League>,
    seasons: Vec<SeasonWithDivisions>,
    form: SeasonForm,
    error: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct SeasonForm {
    /// `tournament` : tournoi ; sinon, saison.
    kind: String,
    league_id: String,
    name: String,
    first_monday: String,
    /// Tournoi : jour et heure de début, dans le fuseau de l'organisation.
    starts_at: String,
    catchup_weeks: String,
    /// Case à cocher : présente seulement si cochée.
    preseason: Option<String>,
}

/// Formulaire vierge : pré-saison cochée.
fn new_season_form() -> SeasonForm {
    SeasonForm { catchup_weeks: "1".into(), preseason: Some("1".into()), ..Default::default() }
}

async fn saisons_page(state: &AppState, user: Viewer, form: SeasonForm, error: Option<String>) -> Result<Response, AppError> {
    let org = current_organization(state).await?;
    let t = SaisonsPage {
        user: Some(user),
        leagues: admin::list_leagues(&state.db, org.id).await?,
        seasons: list_seasons_with_divisions(&state.db, org.id).await?,
        form,
        error,
    };
    Ok(page(if t.error.is_some() { StatusCode::BAD_REQUEST } else { StatusCode::OK }, &t))
}

pub async fn saisons(State(state): State<AppState>, jar: CookieJar, OriginalUri(uri): OriginalUri) -> Result<Response, AppError> {
    let user = require_role(&state, &jar, &uri, Role::Admin).await?;
    saisons_page(&state, viewer_of(&state, user.clone()).await?, new_season_form(), None).await
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct LeagueForm {
    name: String,
}

pub async fn league_post(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Form(f): Form<LeagueForm>,
) -> Result<Response, AppError> {
    let user = require_role(&state, &jar, &parent(&uri, 2), Role::Admin).await?;
    let org = current_organization(&state).await?;
    match svc(admin::create_league(&state.db, org.id, &f.name).await)? {
        Ok(_) => Ok(Redirect::to("/admin/saisons").into_response()),
        Err(msg) => saisons_page(&state, viewer_of(&state, user.clone()).await?, new_season_form(), Some(msg)).await,
    }
}

const MISSING_START: &str = "Indiquez le jour et l'heure de début du tournoi.";

async fn org_timezone(state: &AppState) -> Result<jiff::tz::TimeZone, AppError> {
    Ok(jiff::tz::TimeZone::get(&current_organization(state).await?.timezone).unwrap_or(jiff::tz::TimeZone::UTC))
}

pub async fn season_post(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Form(f): Form<SeasonForm>,
) -> Result<Response, AppError> {
    let user = require_role(&state, &jar, &uri, Role::Admin).await?;
    let result = match (f.league_id.parse::<Uuid>(), f.catchup_weeks.parse::<i32>()) {
        (Ok(league), _) if f.kind == "tournament" => match local_to_timestamp(&f.starts_at, &org_timezone(&state).await?) {
            Some(at) => svc(tournament::create_tournament(&state.db, league, &f.name, at).await)?,
            None => Err(MISSING_START.to_string()),
        },
        (Ok(league), Ok(catchup)) => {
            let preseason = f.preseason.as_ref().map(|_| preseason::PRESEASON_DEFAULT_WEEKS);
            svc(admin::create_season(&state.db, league, &f.name, f.first_monday.trim(), catchup, preseason).await)?
        }
        _ => Err("Ligue ou nombre de semaines de rattrapage invalide.".to_string()),
    };
    match result {
        Ok(s) => Ok(Redirect::to(&format!("/admin/saisons/{}", s.id)).into_response()),
        Err(msg) => saisons_page(&state, viewer_of(&state, user.clone()).await?, f, Some(msg)).await,
    }
}

// ---------- /admin/saisons/{id} ----------

struct DivisionView {
    o: DivisionOverview,
    staff: Vec<UserRef>,
    results: Vec<UserRef>,
    query: String,
    playoffs: PlayoffFields,
    playoffs_state: PlayoffsView,
    error: Option<String>,
}

/// Réglages des playoffs, tels que saisis ou enregistrés.
struct PlayoffFields {
    /// Distingue les champs d'une division à l'autre.
    key: String,
    /// 0 : sans playoffs.
    teams: usize,
    sizes: [usize; 3],
    double: bool,
    third_place: bool,
    low_seeds: bool,
}

impl PlayoffFields {
    /// Sans réglage : pas de playoffs, élimination double et match pour la 3e place présélectionnés.
    fn new(key: impl Into<String>, config: Option<PlayoffConfig>) -> Self {
        let format = config.map(|c| c.format);
        PlayoffFields {
            key: key.into(),
            teams: config.map_or(0, |c| c.teams),
            sizes: PLAYOFF_SIZES,
            double: format.is_none_or(PlayoffFormat::is_double),
            third_place: format != Some(PlayoffFormat::Single),
            low_seeds: format == Some(PlayoffFormat::DoubleLowSeeds),
        }
    }
}

/// Avancement des playoffs d'une division.
enum PlayoffsView {
    /// Saison terminée sans playoffs, ou pas de playoffs réglés.
    None,
    Started,
    Ready {
        /// Qualifiées dans l'ordre.
        qualified: Vec<String>,
        weeks: usize,
        first_week: String,
    },
    /// Raison, et si un match de départage la lève.
    Blocked {
        reason: String,
        tie: bool,
    },
}

async fn playoffs_view(state: &AppState, d: &DivisionOverview, tz: &jiff::tz::TimeZone) -> Result<PlayoffsView, AppError> {
    if d.division.playoffs().is_none() {
        return Ok(PlayoffsView::None);
    }
    Ok(match playoffs::playoffs_status(&state.db, d.division.id, jiff::Timestamp::now()).await? {
        PlayoffsStatus::Started => PlayoffsView::Started,
        PlayoffsStatus::Ready(p) => PlayoffsView::Ready {
            qualified: p.qualified.into_iter().map(|q| q.1).collect(),
            weeks: p.weeks.len(),
            first_week: p.weeks.first().map_or_else(String::new, |w| {
                crate::public::week_period(&splat_db::ts(w.starts_at), &splat_db::ts(w.ends_at), tz)
            }),
        },
        PlayoffsStatus::Blocked(e) => PlayoffsView::Blocked { reason: e.to_string(), tie: e == PlayoffsError::UnresolvedTie },
    })
}

#[derive(Template)]
#[template(path = "admin/season.html")]
struct SeasonPage {
    user: Option<Viewer>,
    overview: SeasonOverview,
    divisions: Vec<DivisionView>,
    /// Champs de la division à créer.
    new_playoffs: PlayoffFields,
    transitions: Vec<(&'static str, &'static str)>,
    /// Démarrage, irréversible donc confirmé : `Some(prête)` pendant les inscriptions.
    start: Option<bool>,
    preseason: PreseasonView,
    /// Étapes de la saison : (libellé, `done` | `current` | `todo`).
    steps: Vec<(&'static str, &'static str)>,
    error: Option<String>,
}

struct SeedRow {
    id: Uuid,
    name: String,
    /// « Division 1, 3e » ; tiret sans saison précédente.
    previous: String,
    players: i64,
    eligible: bool,
    /// Exemptée du premier tour.
    exempt: bool,
}

/// Réglages d'un tournoi pas encore démarré.
struct SetupView {
    format: PlayoffFields,
    /// Toutes les inscrites, la mieux classée d'abord.
    rows: Vec<SeedRow>,
    /// Participantes, dans l'ordre.
    names: Vec<String>,
    playing: usize,
    exempt: usize,
    min: usize,
    /// Choix de la phase : (code, libellé, retenu).
    pickban: Vec<(&'static str, &'static str, bool)>,
    /// Matchs du premier tour en pick/ban.
    pickban_title: Option<String>,
    /// `None` s'il n'y a pas assez d'équipes pour démarrer.
    rounds: Option<i32>,
    /// Début effectif d'un démarrage maintenant.
    starts: String,
    /// Heure enregistrée, pour le champ.
    starts_input: String,
}

impl SetupView {
    fn new(s: TournamentSetup, saved: jiff::Timestamp, tz: &jiff::tz::TimeZone) -> Self {
        let names: Vec<String> = s.eligible().map(|t| t.name.clone()).collect();
        let exempt: Vec<Uuid> = s.eligible().take(s.exempt).map(|t| t.season_team_id).collect();
        let rows = (s.teams.iter())
            .map(|t| SeedRow {
                id: t.season_team_id,
                name: t.name.clone(),
                previous: (t.previous.as_ref())
                    .map_or_else(|| "–".into(), |p| format!("{}, {}", p.division_name, crate::ui::rank_label(p.rank))),
                players: t.roster_size,
                eligible: t.eligible(),
                exempt: exempt.contains(&t.season_team_id),
            })
            .collect();
        SetupView {
            format: PlayoffFields::new("tournoi", Some(PlayoffConfig { teams: names.len(), format: s.format })),
            rows,
            playing: names.len(),
            names,
            exempt: s.exempt,
            min: TOURNAMENT_MIN,
            pickban: PickbanFrom::ALL.map(|p| (p.code(), p.label(), s.pickban_from == Some(p))).to_vec(),
            pickban_title: s.pickban_title(),
            rounds: s.rounds,
            starts: crate::public::fmt_datetime(&splat_db::ts(s.starts_at), tz),
            starts_input: input_value(saved, tz),
        }
    }
}

/// Page d'un tournoi, à la place de celle d'une saison.
#[derive(Template)]
#[template(path = "admin/tournament.html")]
struct TournamentPage {
    user: Option<Viewer>,
    /// Tour en cours, une fois démarré.
    progress: Option<String>,
    overview: SeasonOverview,
    /// Division unique, qui porte l'arbre.
    d: DivisionView,
    /// « sam. 10/01 à 14:00 »
    starts: String,
    /// `None` une fois démarré.
    setup: Option<SetupView>,
    transitions: Vec<(&'static str, &'static str)>,
    steps: Vec<(&'static str, &'static str)>,
    error: Option<String>,
}

/// La pré-saison n'est pas un statut : elle se joue pendant les inscriptions, à partir de son premier lundi.
fn season_steps(status: SeasonStatus, preseason_first: Option<&str>, today: &str) -> Vec<(&'static str, &'static str)> {
    let mut labels = vec!["Brouillon", "Inscriptions"];
    if preseason_first.is_some() {
        labels.push("Pré-saison");
    }
    labels.extend(["En cours", "Terminée"]);
    let current = match status {
        SeasonStatus::Draft => 0,
        // Dates `AAAA-MM-JJ` : l'ordre du texte est l'ordre chronologique.
        SeasonStatus::Registration => 1 + usize::from(preseason_first.is_some_and(|d| d <= today)),
        SeasonStatus::Running => labels.len() - 2,
        SeasonStatus::Finished => labels.len() - 1,
    };
    let state = |i: usize| match i.cmp(&current) {
        std::cmp::Ordering::Less => "done",
        std::cmp::Ordering::Equal => "current",
        std::cmp::Ordering::Greater => "todo",
    };
    labels.into_iter().enumerate().map(|(i, l)| (l, state(i))).collect()
}

/// Configuration de la pré-saison (#25) ; ses semaines ont leur page (`preseason_weeks`).
struct PreseasonView {
    config: Option<PreseasonConfig>,
    /// Durée affichée, en semaines.
    weeks: i32,
    /// ⌈semaines / 2⌉.
    default_min: usize,
    /// Fermeture automatique des inscriptions ; `None` sans pré-saison.
    closes: Option<String>,
    closed: bool,
    /// Inscriptions fermées, saison en inscription, aucun calendrier : un lien exceptionnel peut être créé.
    can_link: bool,
    links: Vec<LinkRow>,
}

/// Lien d'inscription exceptionnel.
struct LinkRow {
    id: Uuid,
    url: String,
    expires: String,
    /// `None` : pas encore utilisé.
    used: Option<String>,
    expired: bool,
}

async fn preseason_view(state: &AppState, overview: &SeasonOverview) -> Result<PreseasonView, AppError> {
    let season_id = overview.season.id;
    let tz = current_organization(state).await?.timezone;
    let now = jiff::Timestamp::now();
    let closes_at = teams::registration_closes_at(&state.db, season_id).await?;
    let closed = closes_at.is_some_and(|at| at <= now);
    let links = teams::registration_links(&state.db, season_id)
        .await?
        .into_iter()
        .map(|l| LinkRow {
            id: l.id,
            url: site_url(state, &format!("/inscriptions/{}", l.token)),
            expires: fmt_date(&l.expires_at, &tz),
            used: l.used_at.map(|at| fmt_date(&at, &tz)),
            expired: l.expires_at.to_jiff() <= now,
        })
        .collect();
    let can_link =
        closed && overview.season.status == SeasonStatus::Registration && !overview.divisions.iter().any(|d| d.has_schedule);
    let config = preseason::preseason_config(&state.db, season_id).await?;
    let weeks = config.as_ref().map_or(preseason::PRESEASON_DEFAULT_WEEKS, |c| c.rounds);
    let default_min = splat_core::preseason::eligibility::default_min_preseason_matches(weeks as usize);
    let closes = closes_at.map(|at| fmt_date(&splat_db::ts(at), &tz));
    Ok(PreseasonView { config, weeks, default_min, closes, closed, can_link, links })
}

#[derive(Deserialize, Default)]
pub struct SeasonQuery {
    division: Option<String>,
    q: Option<String>,
}

/// Saison de l'organisation courante ou 404.
pub(crate) async fn overview(state: &AppState, season_id: &str) -> Result<SeasonOverview, AppError> {
    let org = current_organization(state).await?;
    let ov = svc(admin::season_admin_overview(&state.db, uuid(season_id)?).await)?
        .map_err(|e| AppError::status(StatusCode::NOT_FOUND, e))?;
    if ov.season.organization_id != org.id {
        return Err(AppError::status(StatusCode::NOT_FOUND, "saison introuvable"));
    }
    Ok(ov)
}

async fn season_page(
    state: &AppState,
    user: Viewer,
    season_id: &str,
    search: SeasonQuery,
    error: Option<(String, Option<Uuid>)>,
) -> Result<Response, AppError> {
    let overview = overview(state, season_id).await?;
    let org_id = overview.season.organization_id;
    let query = search.q.unwrap_or_default().trim().to_string();
    let searched = search.division.and_then(|d| d.parse::<Uuid>().ok());
    let tz = jiff::tz::TimeZone::get(&current_organization(state).await?.timezone).unwrap_or(jiff::tz::TimeZone::UTC);
    let mut divisions = vec![];
    for o in &overview.divisions {
        let staff = admin::list_division_staff(&state.db, o.division.id).await?;
        let mut results = vec![];
        let mut shown = String::new();
        if searched == Some(o.division.id) && !query.is_empty() {
            results = admin::search_users(&state.db, org_id, &query, 10).await?;
            results.retain(|r| !staff.iter().any(|s| s.user_id == r.user_id));
            shown = query.clone();
        }
        divisions.push(DivisionView {
            o: o.clone(),
            staff,
            results,
            query: shown,
            playoffs: PlayoffFields::new(o.division.id.to_string(), o.division.playoffs()),
            playoffs_state: playoffs_view(state, o, &tz).await?,
            error: error.as_ref().filter(|e| e.1 == Some(o.division.id)).map(|e| e.0.clone()),
        });
    }
    let transitions = match overview.season.status {
        SeasonStatus::Draft => vec![("registration", "Ouvrir les inscriptions")],
        SeasonStatus::Registration => vec![("draft", "Repasser en brouillon")],
        _ => vec![],
    };
    let ready = !divisions.is_empty() && divisions.iter().all(|d| d.o.has_schedule && d.o.team_count >= 2);
    let start = (overview.season.status == SeasonStatus::Registration).then_some(ready);
    let error = error.filter(|e| e.1.is_none()).map(|e| e.0);
    let failed = error.is_some() || divisions.iter().any(|d| d.error.is_some());
    let status = if failed { StatusCode::BAD_REQUEST } else { StatusCode::OK };
    if overview.season.kind == SeasonKind::Tournament
        && let Some(d) = divisions.pop()
    {
        let starts_at = overview.season.starts_at.unwrap_or(overview.season.created_at);
        let starts = crate::public::fmt_datetime(&starts_at, &tz);
        let setup = tournament::tournament_setup(&state.db, overview.season.id, jiff::Timestamp::now()).await?;
        let setup = setup.map(|s| SetupView::new(s, starts_at.to_jiff(), &tz));
        let steps = season_steps(overview.season.status, None, "");
        let bracket = playoffs::bracket_state(&state.db, d.o.division.id).await?;
        let progress = bracket.as_ref().and_then(crate::bracket::progress);
        return Ok(page(
            status,
            &TournamentPage { user: Some(user), progress, overview, d, starts, setup, transitions, steps, error },
        ));
    }
    let preseason = preseason_view(state, &overview).await?;
    let today = jiff::Timestamp::now().to_zoned_datetime(tz).date().to_string();
    let first = preseason.config.as_ref().map(|c| c.first_monday.as_str());
    let steps = season_steps(overview.season.status, first, &today);
    let new_playoffs = PlayoffFields::new("new", None);
    Ok(page(
        status,
        &SeasonPage { user: Some(user), overview, divisions, new_playoffs, transitions, start, preseason, steps, error },
    ))
}

pub async fn season(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<String>,
    Query(q): Query<SeasonQuery>,
) -> Result<Response, AppError> {
    let user = require_role(&state, &jar, &uri, Role::Admin).await?;
    season_page(&state, viewer_of(&state, user.clone()).await?, &id, q, None).await
}

/// Rendu commun d'un résultat d'action : redirection si succès, page de la saison avec le motif sinon.
async fn outcome<T>(
    state: &AppState,
    user: Viewer,
    season_id: &str,
    division: Option<Uuid>,
    r: splat_db::Result<T>,
) -> Result<Response, AppError> {
    match svc(r)? {
        Ok(_) => Ok(Redirect::to(&format!("/admin/saisons/{season_id}")).into_response()),
        Err(msg) => season_page(state, user, season_id, SeasonQuery::default(), Some((msg, division))).await,
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct StatusForm {
    to: String,
}

pub async fn status_post(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<String>,
    Form(f): Form<StatusForm>,
) -> Result<Response, AppError> {
    let user = require_role(&state, &jar, &parent(&uri, 3), Role::Admin).await?;
    let season = overview(&state, &id).await?.season;
    let sid = season.id;
    let to = match f.to.as_str() {
        "draft" => SeasonStatus::Draft,
        "registration" => SeasonStatus::Registration,
        "running" => SeasonStatus::Running,
        _ => return Err(AppError::status(StatusCode::BAD_REQUEST, "Statut inconnu")),
    };
    let user = viewer_of(&state, user).await?;
    if season.kind == SeasonKind::Tournament && to == SeasonStatus::Running {
        let r = tournament::start_tournament(&state.db, sid, jiff::Timestamp::now()).await;
        return outcome(&state, user, &id, None, r).await;
    }
    outcome(&state, user, &id, None, admin::set_season_status(&state.db, sid, to).await).await
}

/// Nouvel ordre d'après les places saisies, `seeds` étant dans l'ordre affiché. Une équipe déplacée prend la place demandée,
/// celles qui l'occupaient ou la suivent se décalent.
fn reorder(seeds: &[(Uuid, usize)]) -> Vec<Uuid> {
    let mut order: Vec<_> = (1..).zip(seeds).map(|(old, &(id, new))| ((new, new.cmp(&old)), id)).collect();
    order.sort_by_key(|o| o.0); // stable
    order.into_iter().map(|o| o.1).collect()
}

/// POST /admin/saisons/{id}/tournoi : heure de début, format et têtes de série (un champ par équipe : inscription → place).
pub async fn tournament_post(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<String>,
    Form(fields): Form<Vec<(String, String)>>,
) -> Result<Response, AppError> {
    let user = require_role(&state, &jar, &parent(&uri, 3), Role::Admin).await?;
    let sid = overview(&state, &id).await?.season.id;
    let user = viewer_of(&state, user).await?;
    let get = |k: &str| fields.iter().find(|f| f.0 == k).map(|f| f.1.as_str());
    let format = match (get("playoff_format"), get("third_place")) {
        (Some("double"), _) => PlayoffFormat::Double,
        (Some("single"), Some(_)) => PlayoffFormat::SingleThirdPlace,
        (Some("single"), None) => PlayoffFormat::Single,
        _ => return Err(AppError::status(StatusCode::BAD_REQUEST, "Format inconnu")),
    };
    let Some(starts_at) = local_to_timestamp(get("starts_at").unwrap_or_default(), &org_timezone(&state).await?) else {
        let e = Some((MISSING_START.to_string(), None));
        return season_page(&state, user, &id, SeasonQuery::default(), e).await;
    };
    let pickban_from = match get("pickban_from").unwrap_or_default() {
        "" => None,
        code => Some(PickbanFrom::parse(code).ok_or_else(|| AppError::status(StatusCode::BAD_REQUEST, "Phase inconnue"))?),
    };
    let settings = TournamentSettings { starts_at, format, pickban_from };
    let seeds: Result<Vec<(Uuid, usize)>, std::num::ParseIntError> =
        fields.iter().filter_map(|(k, v)| Some((k.parse().ok()?, v))).map(|(id, v)| Ok((id, v.trim().parse()?))).collect();
    let Ok(seeds) = seeds else {
        let e = Some(("Les places sont des nombres entiers.".to_string(), None));
        return season_page(&state, user, &id, SeasonQuery::default(), e).await;
    };
    outcome(&state, user, &id, None, tournament::save_tournament_setup(&state.db, sid, settings, &reorder(&seeds)).await).await
}

/// Champs de `admin/playoff_fields.html`.
#[derive(Deserialize, Default)]
#[serde(default)]
pub struct PlayoffForm {
    /// Vide : sans playoffs.
    playoff_teams: String,
    playoff_format: String,
    /// Case à cocher : présente seulement si cochée. Élimination simple.
    third_place: Option<String>,
    /// `losers` : la 5e et la 6e commencent dans l'arbre perdant. Élimination double à 6.
    low_seeds: String,
}

impl PlayoffForm {
    fn config(&self) -> Result<Option<PlayoffConfig>, String> {
        if self.playoff_teams.is_empty() {
            return Ok(None);
        }
        let teams = self.playoff_teams.parse().map_err(|_| PlayoffsError::InvalidSize.to_string())?;
        let format = match (self.playoff_format.as_str(), teams) {
            ("single", _) if self.third_place.is_some() => PlayoffFormat::SingleThirdPlace,
            ("single", _) => PlayoffFormat::Single,
            ("double", 6) if self.low_seeds == "losers" => PlayoffFormat::DoubleLowSeeds,
            ("double", _) => PlayoffFormat::Double,
            _ => return Err("Choisissez le format des playoffs.".into()),
        };
        Ok(Some(PlayoffConfig { teams, format }))
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct DivisionCreateForm {
    name: String,
    rank: String,
    #[serde(flatten)]
    playoffs: PlayoffForm,
}

pub async fn division_create(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<String>,
    Form(f): Form<DivisionCreateForm>,
) -> Result<Response, AppError> {
    let user = require_role(&state, &jar, &parent(&uri, 3), Role::Admin).await?;
    let sid = overview(&state, &id).await?.season.id;
    let parsed = f.rank.trim().parse::<i32>().map_err(|_| "Le rang doit être un entier ≥ 1.".to_string());
    let (rank, playoffs) = match parsed.and_then(|r| Ok((r, f.playoffs.config()?))) {
        Ok(v) => v,
        Err(msg) => {
            let e = Some((msg, None));
            return season_page(&state, viewer_of(&state, user.clone()).await?, &id, SeasonQuery::default(), e).await;
        }
    };
    outcome(
        &state,
        viewer_of(&state, user.clone()).await?,
        &id,
        None,
        admin::create_division_with_playoffs(&state.db, sid, &f.name, rank, playoffs).await,
    )
    .await
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct DivisionForm {
    name: Option<String>,
    rank: Option<String>,
    op: Option<String>,
    user_id: Option<String>,
    #[serde(flatten)]
    playoffs: PlayoffForm,
}

/// POST /admin/saisons/{id}/divisions/{division}/{action} : modifier, supprimer, generer, effacer, playoffs,
/// demarrer-playoffs, referents.
pub async fn division_action(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path((id, did, action)): Path<(String, String, String)>,
    Form(f): Form<DivisionForm>,
) -> Result<Response, AppError> {
    let user = require_role(&state, &jar, &parent(&uri, 3), Role::Admin).await?;
    let ov = overview(&state, &id).await?;
    let did = uuid(&did)?;
    if !ov.divisions.iter().any(|d| d.division.id == did) {
        return Err(AppError::status(StatusCode::NOT_FOUND, "division introuvable"));
    }
    let db = &state.db;
    let user = viewer_of(&state, user.clone()).await?;
    let invalid = |m: &str| Some((m.to_string(), Some(did)));
    match action.as_str() {
        "modifier" => {
            let rank = match f.rank.as_deref().map(str::trim) {
                None | Some("") => None,
                Some(r) => match r.parse::<i32>() {
                    Ok(r) => Some(r),
                    Err(_) => {
                        return season_page(&state, user, &id, Default::default(), invalid("Le rang doit être un entier ≥ 1."))
                            .await;
                    }
                },
            };
            outcome(&state, user, &id, Some(did), admin::update_division(db, did, f.name.as_deref(), rank).await).await
        }
        "supprimer" => outcome(&state, user, &id, Some(did), admin::delete_division(db, did).await).await,
        "generer" => outcome(&state, user, &id, Some(did), season::generate_division_schedule(db, did).await).await,
        "effacer" => outcome(&state, user, &id, Some(did), admin::clear_division_schedule(db, did).await).await,
        "playoffs" => match f.playoffs.config() {
            Ok(config) => outcome(&state, user, &id, Some(did), playoffs::set_division_playoffs(db, did, config).await).await,
            Err(msg) => season_page(&state, user, &id, Default::default(), invalid(&msg)).await,
        },
        "demarrer-playoffs" => {
            let r = playoffs::start_playoffs(db, did, jiff::Timestamp::now()).await;
            outcome(&state, user, &id, Some(did), r).await
        }
        "referents" => {
            let Some(uid) = f.user_id.as_deref().and_then(|u| u.parse::<Uuid>().ok()) else {
                return Err(AppError::status(StatusCode::BAD_REQUEST, "Utilisateur invalide"));
            };
            let r = match f.op.as_deref() {
                Some("ajouter") => admin::add_division_staff(db, did, uid).await,
                Some("retirer") => admin::remove_division_staff(db, did, uid).await,
                _ => return Err(AppError::status(StatusCode::BAD_REQUEST, "Opération inconnue")),
            };
            outcome(&state, user, &id, Some(did), r).await
        }
        _ => Err(AppError::status(StatusCode::NOT_FOUND, "Page introuvable")),
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct PreseasonForm {
    enabled: Option<String>,
    rounds: String,
    first_monday: String,
    min_matches: String,
    /// Suppression confirmée du brouillon des semaines retirées.
    drop_drafts: Option<String>,
}

/// POST /admin/saisons/{id}/pre-saison : configuration (case décochée = pas de pré-saison).
pub async fn preseason_post(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<String>,
    Form(f): Form<PreseasonForm>,
) -> Result<Response, AppError> {
    let user = require_role(&state, &jar, &parent(&uri, 3), Role::Admin).await?;
    let sid = overview(&state, &id).await?.season.id;
    let user = viewer_of(&state, user.clone()).await?;
    let min_matches = match f.min_matches.trim() {
        "" => Ok(None),
        m => m.parse().map(Some),
    };
    let config = match (f.enabled, f.rounds.trim().parse(), min_matches) {
        (None, _, _) => None,
        (Some(_), Ok(rounds), Ok(min_matches)) => {
            Some(PreseasonConfig { rounds, first_monday: f.first_monday.trim().into(), min_matches })
        }
        _ => {
            let e = Some(("Durée et minimum de matchs : nombres entiers attendus.".to_string(), None));
            return season_page(&state, user, &id, SeasonQuery::default(), e).await;
        }
    };
    let drop_drafts = f.drop_drafts.is_some();
    let r = preseason::set_preseason_config(&state.db, sid, config.as_ref(), drop_drafts, jiff::Timestamp::now()).await;
    match (r, config) {
        (Err(Error::PreseasonDraftRemoval(weeks)), Some(c)) => {
            crate::preseason_weeks::confirm_removal(&state, user, &id, weeks, c).await
        }
        (r, _) => outcome(&state, user, &id, None, r).await,
    }
}

/// POST /admin/saisons/{id}/liens : lien d'inscription exceptionnel, affiché ensuite sur la page de la saison.
pub async fn link_create(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<String>,
) -> Result<Response, AppError> {
    let user = require_role(&state, &jar, &parent(&uri, 3), Role::Admin).await?;
    let sid = overview(&state, &id).await?.season.id;
    let r = teams::create_registration_link(&state.db, sid, user.id, jiff::Timestamp::now()).await;
    outcome(&state, viewer_of(&state, user).await?, &id, None, r).await
}

/// POST /admin/saisons/{id}/liens/{link}/annuler
pub async fn link_cancel(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path((id, link)): Path<(String, String)>,
) -> Result<Response, AppError> {
    let user = require_role(&state, &jar, &parent(&uri, 3), Role::Admin).await?;
    let sid = overview(&state, &id).await?.season.id;
    let r = teams::cancel_registration_link(&state.db, sid, uuid(&link)?).await;
    outcome(&state, viewer_of(&state, user).await?, &id, None, r).await
}

// ---------- /admin/saisons/{id}/semaines ----------

/// `lun. 12/01 à 21:00`, dans le fuseau de l'organisation.
pub(crate) fn fmt_date(ts: &splat_db::Ts, tz: &str) -> String {
    const DAYS: [&str; 7] = ["lun.", "mar.", "mer.", "jeu.", "ven.", "sam.", "dim."];
    let z = match jiff::tz::TimeZone::get(tz) {
        Ok(tz) => ts.to_jiff().to_zoned_datetime(tz),
        Err(_) => ts.to_jiff().to_zoned_datetime(jiff::tz::TimeZone::UTC),
    };
    let day = DAYS[z.weekday().to_monday_zero_offset() as usize];
    format!("{day} {:02}/{:02} à {:02}:{:02}", z.day(), z.month(), z.hour(), z.minute())
}

struct WeekRow {
    index: i32,
    starts: String,
    ends: String,
    kind: &'static str,
    state: &'static str,
    /// Semaine régulière à venir, non configurée.
    warn: bool,
    pickban: bool,
    /// Tournoi : matchs du tour (« Demi-finales · Arbre perdant : tour 1 »).
    matches: String,
}

#[derive(Template)]
#[template(path = "admin/semaines.html")]
struct SemainesPage {
    user: Option<Viewer>,
    overview: SeasonOverview,
    weeks: Vec<WeekRow>,
    saved: Option<String>,
}

pub async fn semaines(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<String>,
    Query(q): Query<SavedQuery>,
) -> Result<Response, AppError> {
    let user = require_role(&state, &jar, &uri, Role::Admin).await?;
    let overview = overview(&state, &id).await?;
    let tz = current_organization(&state).await?.timezone;
    let status = week_config::season_weeks_config_status(&state.db, overview.season.id, DivisionKind::Division).await?;
    let now = jiff::Timestamp::now();
    let bracket = tournament_bracket(&state, &overview).await?;
    let weeks = status
        .iter()
        .map(|w| WeekRow {
            index: w.index,
            starts: fmt_date(&w.starts_at, &tz),
            ends: fmt_date(&w.ends_at, &tz),
            kind: week_kind_label(w.kind, overview.season.kind),
            state: match w.state {
                WeekConfigState::Configured => "configurée",
                WeekConfigState::Partial => "partielle",
                WeekConfigState::Missing => "à faire",
            },
            warn: w.kind == WeekKind::Regular && w.state != WeekConfigState::Configured && w.ends_at.to_jiff() > now,
            pickban: matches!(w.config, Some(WeekConfig::Pickban { .. })),
            matches: round_matches(bracket.as_ref(), w.index),
        })
        .collect();
    Ok(page(StatusCode::OK, &SemainesPage { user: Some(viewer_of(&state, user).await?), overview, weeks, saved: q.saved }))
}

/// Tableau d'un tournoi démarré ; `None` pour une saison.
async fn tournament_bracket(state: &AppState, overview: &SeasonOverview) -> Result<Option<Bracket>, AppError> {
    match overview.divisions.first() {
        Some(d) if overview.season.kind == SeasonKind::Tournament => {
            Ok(playoffs::bracket_state(&state.db, d.division.id).await?.map(|s| s.bracket))
        }
        _ => Ok(None),
    }
}

fn round_matches(bracket: Option<&Bracket>, round: i32) -> String {
    bracket.map(|b| b.round_title(round)).unwrap_or_default()
}

fn week_kind_label(k: WeekKind, season: SeasonKind) -> &'static str {
    match k {
        WeekKind::Playoff if season == SeasonKind::Tournament => "Tournoi",
        WeekKind::Regular => "Régulière",
        WeekKind::Catchup => "Rattrapage",
        WeekKind::Tiebreak => "Départage",
        WeekKind::Playoff => "Playoffs",
        WeekKind::Preseason => "Pré-saison",
    }
}

// ---------- /admin/saisons/{id}/semaines/{index} ----------

struct Opt {
    value: &'static str,
    label: &'static str,
    selected: bool,
}

struct GameView {
    number: i32,
    modes: Vec<Opt>,
    stages: Vec<Opt>,
}

struct PoolView {
    code: &'static str,
    name: &'static str,
    all: bool,
    stages: Vec<(&'static str, &'static str, bool)>,
}

/// Valeurs du formulaire, telles que saisies ou déduites d'une configuration existante.
#[derive(Clone)]
struct WeekForm {
    pickban: bool,
    /// (mode, carte) des manches 1 à 7 ; chaînes vides si non choisi.
    games: Vec<(String, String)>,
    game0_stage: String,
    bans: String,
    pools: Vec<(Mode, bool, Vec<String>)>,
}

impl WeekForm {
    fn blank() -> Self {
        WeekForm {
            pickban: false,
            games: week_config::DEFAULT_MODES.iter().map(|m| (m.code().to_string(), String::new())).collect(),
            game0_stage: STAGES[0].id.to_string(),
            bans: "1".into(),
            pools: Mode::ALL.iter().map(|m| (*m, true, vec![])).collect(),
        }
    }

    fn from_config(c: &WeekConfig) -> Self {
        let mut f = Self::blank();
        match c {
            WeekConfig::Imposed { games } => {
                f.games = games.iter().map(|g| (g.1.code().to_string(), g.2.clone())).collect();
            }
            WeekConfig::Pickban { game0_stage, bans_per_turn, games, pools } => {
                f.pickban = true;
                f.game0_stage = game0_stage.clone();
                f.bans = bans_per_turn.to_string();
                f.games = games.iter().map(|g| (g.1.code().to_string(), String::new())).collect();
                for (mode, all, stages) in &mut f.pools {
                    if let Some(p) = pools.iter().find(|p| p.mode == *mode) {
                        *all = p.stages.is_none();
                        *stages = p.stages.clone().unwrap_or_default();
                    }
                }
            }
        }
        f
    }

    fn from_fields(fields: &[(String, String)]) -> Self {
        let get = |k: &str| fields.iter().find(|(n, _)| n == k).map(|(_, v)| v.trim().to_string()).unwrap_or_default();
        WeekForm {
            pickban: get("map_mode") == "pickban",
            games: (1..=7).map(|n| (get(&format!("mode_{n}")), get(&format!("stage_{n}")))).collect(),
            game0_stage: get("game0_stage"),
            bans: get("bans_per_turn"),
            pools: Mode::ALL
                .iter()
                .map(|m| {
                    let stages = fields.iter().filter(|(n, _)| *n == format!("pool_stage_{}", m.code())).map(|f| f.1.clone());
                    (*m, !get(&format!("pool_all_{}", m.code())).is_empty(), stages.collect())
                })
                .collect(),
        }
    }

    /// Une carte au hasard par manche, jamais deux fois la même ; les modes ne changent pas.
    fn draw_stages(&mut self) {
        for ((_, stage), id) in self.games.iter_mut().zip(week_config::shuffled_stages()) {
            *stage = id.to_string();
        }
    }

    /// Configuration à enregistrer, ou motif de refus (le service valide le reste : cartes connues, listes vides…).
    fn to_config(&self) -> Result<WeekConfig, String> {
        let mut modes = vec![];
        for (i, (m, _)) in self.games.iter().enumerate() {
            modes.push(Mode::parse(m).ok_or_else(|| format!("Choisissez un mode pour la manche {}.", i + 1))?);
        }
        let numbered = |i: usize| i as i32 + 1;
        if !self.pickban {
            let mut games = vec![];
            for (i, (m, (_, stage))) in modes.iter().zip(&self.games).enumerate() {
                if stage.is_empty() {
                    return Err(format!("Choisissez une carte pour la manche {}.", i + 1));
                }
                games.push((numbered(i), *m, stage.clone()));
            }
            return Ok(WeekConfig::Imposed { games });
        }
        let bans_per_turn =
            self.bans.parse::<i32>().map_err(|_| "Le nombre de bans par tour doit être un entier.".to_string())?;
        let pools = self
            .pools
            .iter()
            .filter(|(m, ..)| modes.contains(m))
            .map(|(mode, all, stages)| WeekPool { mode: *mode, stages: (!all).then(|| stages.clone()) })
            .collect();
        Ok(WeekConfig::Pickban {
            game0_stage: self.game0_stage.clone(),
            bans_per_turn,
            games: modes.iter().enumerate().map(|(i, m)| (numbered(i), *m)).collect(),
            pools,
        })
    }
}

#[derive(Template)]
#[template(path = "admin/semaine.html")]
struct SemainePage {
    user: Option<Viewer>,
    overview: SeasonOverview,
    week: WeekRow,
    pickban: bool,
    games: Vec<GameView>,
    stage_options: Vec<Opt>,
    pools: Vec<PoolView>,
    bans_options: Vec<(i32, bool)>,
    locked: bool,
    has_previous: bool,
    /// « Semaine » ou « Tour ».
    unit: &'static str,
    /// Semaine de pré-saison : cartes imposées seulement.
    preseason: bool,
    info: Option<String>,
    error: Option<String>,
}

async fn semaine_page(
    state: &AppState,
    user: Viewer,
    (season_id, index): (&str, &str),
    kind: DivisionKind,
    form: Option<WeekForm>,
    copy: bool,
    // Information ou erreur à afficher.
    notice: Result<Option<String>, String>,
) -> Result<Response, AppError> {
    let overview = overview(state, season_id).await?;
    let tournament = overview.season.kind == SeasonKind::Tournament;
    let not_found = || AppError::status(StatusCode::NOT_FOUND, "semaine introuvable");
    let index: i32 = index.parse().map_err(|_| not_found())?;
    let tz = current_organization(state).await?.timezone;
    let status = week_config::season_weeks_config_status(&state.db, overview.season.id, kind).await?;
    let current = status.iter().find(|w| w.index == index).ok_or_else(not_found)?;
    let previous = status.iter().find(|w| w.index == index - 1);
    let locked = week_config::season_week_locked(&state.db, overview.season.id, kind, index).await?;
    let (mut info, error) = match notice {
        Ok(info) => (info, None),
        Err(e) => (None, Some(e)),
    };
    let form = match form {
        Some(f) => f,
        None if copy => match previous.and_then(|p| p.config.as_ref()) {
            Some(c) => {
                let from = if tournament { "le tour précédent" } else { "la semaine précédente" };
                info = Some(format!("Formulaire prérempli avec {from} : rien n'est enregistré tant que vous n'enregistrez pas."));
                WeekForm::from_config(c)
            }
            None => {
                info = Some("La semaine précédente n'est pas configurée : rien à copier.".to_string());
                current.config.as_ref().map_or_else(WeekForm::blank, WeekForm::from_config)
            }
        },
        None => current.config.as_ref().map_or_else(WeekForm::blank, WeekForm::from_config),
    };
    let opts = |all: Vec<(&'static str, &'static str)>, chosen: &str| {
        all.into_iter().map(|(value, label)| Opt { value, label, selected: value == chosen }).collect::<Vec<_>>()
    };
    let modes: Vec<_> = Mode::ALL.iter().map(|m| (m.code(), m.name())).collect();
    let stages: Vec<_> = STAGES.iter().map(|s| (s.id, s.name)).collect();
    let games = form
        .games
        .iter()
        .enumerate()
        .map(|(i, (m, s))| GameView { number: i as i32 + 1, modes: opts(modes.clone(), m), stages: opts(stages.clone(), s) })
        .collect();
    let pools = form
        .pools
        .iter()
        .map(|(m, all, chosen)| PoolView {
            code: m.code(),
            name: m.name(),
            all: *all,
            stages: STAGES.iter().map(|s| (s.id, s.name, chosen.iter().any(|c| c == s.id))).collect(),
        })
        .collect();
    let week = WeekRow {
        index,
        starts: fmt_date(&current.starts_at, &tz),
        ends: fmt_date(&current.ends_at, &tz),
        kind: week_kind_label(current.kind, overview.season.kind),
        state: "",
        warn: false,
        pickban: form.pickban,
        matches: round_matches(tournament_bracket(state, &overview).await?.as_ref(), index),
    };
    let status = if error.is_some() { StatusCode::BAD_REQUEST } else { StatusCode::OK };
    let t = SemainePage {
        user: Some(user),
        unit: if tournament { "Tour" } else { "Semaine" },
        overview,
        week,
        pickban: form.pickban,
        games,
        stage_options: opts(stages, &form.game0_stage),
        bans_options: (0..=3).map(|n| (n, n.to_string() == form.bans)).collect(),
        pools,
        locked,
        has_previous: previous.is_some(),
        preseason: kind == DivisionKind::Preseason,
        info,
        error,
    };
    Ok(page(status, &t))
}

/// Écran de configuration d'une semaine, pour les divisions ou la pré-saison.
pub(crate) async fn week_get(
    state: &AppState,
    jar: &CookieJar,
    uri: &Uri,
    (id, index): (String, String),
    kind: DivisionKind,
    copy: bool,
) -> Result<Response, AppError> {
    let user = require_role(state, jar, uri, Role::Admin).await?;
    semaine_page(state, viewer_of(state, user).await?, (&id, &index), kind, None, copy, Ok(None)).await
}

/// `op=generer` : réaffiche le formulaire avec des cartes tirées au hasard, sans rien enregistrer. Sinon :
/// enregistre la configuration, puis renvoie sur la liste des semaines (`back`, sous la page de la saison).
pub(crate) async fn week_post(
    state: &AppState,
    jar: &CookieJar,
    uri: &Uri,
    (id, index): (String, String),
    kind: DivisionKind,
    back: &str,
    fields: &[(String, String)],
) -> Result<Response, AppError> {
    let user = require_role(state, jar, uri, Role::Admin).await?;
    let sid = overview(state, &id).await?.season.id;
    let number: i32 = index.parse().map_err(|_| AppError::status(StatusCode::NOT_FOUND, "semaine introuvable"))?;
    let mut form = WeekForm::from_fields(fields);
    if fields.iter().any(|(k, v)| k == "op" && v == "generer") {
        let user = viewer_of(state, user).await?;
        if week_config::season_week_locked(&state.db, sid, kind, number).await? {
            return semaine_page(state, user, (&id, &index), kind, None, false, Err(Error::WeekLocked.to_string())).await;
        }
        let info = if form.pickban {
            "Rien à générer en pick/ban : les équipes choisissent les cartes. Passez en cartes imposées pour en tirer au hasard."
        } else {
            form.draw_stages();
            "Cartes tirées au hasard, sans doublon : rien n'est enregistré tant que vous n'enregistrez pas."
        };
        return semaine_page(state, user, (&id, &index), kind, Some(form), false, Ok(Some(info.into()))).await;
    }
    let result = match form.to_config() {
        Err(msg) => Err(msg),
        Ok(config) => svc(week_config::set_season_week_config(&state.db, sid, kind, number, &config).await)?.map(|_| ()),
    };
    match result {
        Ok(()) => Ok(Redirect::to(&format!("/admin/saisons/{id}/{back}?saved={number}")).into_response()),
        Err(msg) => semaine_page(state, viewer_of(state, user).await?, (&id, &index), kind, Some(form), false, Err(msg)).await,
    }
}

pub async fn semaine(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(path): Path<(String, String)>,
    Query(q): Query<CopyQuery>,
) -> Result<Response, AppError> {
    week_get(&state, &jar, &uri, path, DivisionKind::Division, q.copier.is_some()).await
}

#[derive(Deserialize)]
pub struct CopyQuery {
    pub(crate) copier: Option<String>,
}

pub async fn semaine_post(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(path): Path<(String, String)>,
    Form(fields): Form<Vec<(String, String)>>,
) -> Result<Response, AppError> {
    week_post(&state, &jar, &uri, path, DivisionKind::Division, "semaines", &fields).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn etape_courante_de_la_saison() {
        let current = |s, first| {
            let steps = season_steps(s, first, "2027-01-10");
            assert_eq!(steps.iter().filter(|x| x.1 == "current").count(), 1);
            steps.into_iter().find(|x| x.1 == "current").unwrap().0
        };
        assert_eq!(current(SeasonStatus::Draft, None), "Brouillon");
        assert_eq!(current(SeasonStatus::Registration, None), "Inscriptions");
        assert_eq!(current(SeasonStatus::Registration, Some("2027-01-11")), "Inscriptions");
        assert_eq!(current(SeasonStatus::Registration, Some("2027-01-04")), "Pré-saison");
        assert_eq!(current(SeasonStatus::Running, Some("2027-01-04")), "En cours");
        assert_eq!(current(SeasonStatus::Finished, None), "Terminée");
    }

    #[test]
    fn places_saisies() {
        let ids: Vec<Uuid> = (1..=4).map(Uuid::from_u128).collect();
        let order = |places: [usize; 4]| {
            let seeds: Vec<_> = ids.iter().copied().zip(places).collect();
            reorder(&seeds).into_iter().map(|id| id.as_u128()).collect::<Vec<_>>()
        };
        assert_eq!(order([1, 2, 3, 4]), [1, 2, 3, 4]);
        assert_eq!(order([1, 2, 3, 1]), [4, 1, 2, 3], "la 4e passe première");
        assert_eq!(order([3, 2, 3, 4]), [2, 3, 1, 4], "la 1re descend à la 3e place");
        assert_eq!(order([4, 2, 3, 1]), [4, 2, 3, 1], "échange");
    }

    #[test]
    fn tirage_sans_doublon_modes_conserves() {
        let modes = |f: &WeekForm| f.games.iter().map(|g| g.0.clone()).collect::<Vec<_>>();
        let mut seen = std::collections::HashSet::new();
        for _ in 0..500 {
            let mut f = WeekForm::blank();
            f.draw_stages();
            assert_eq!(modes(&f), modes(&WeekForm::blank()));
            let drawn: std::collections::HashSet<_> = f.games.iter().map(|g| g.1.clone()).collect();
            assert!(drawn.len() == 7 && drawn.iter().all(|d| STAGES.iter().any(|s| s.id == d)), "{drawn:?}");
            seen.extend(drawn);
        }
        assert_eq!(seen.len(), STAGES.len(), "toutes les cartes du jeu peuvent sortir");
    }
}
