//! Back-office `/admin` : réglages, saisons, divisions, référents, calendrier. Handlers minces : tout passe par `splat_db`.

use askama::Template;
use axum::Form;
use axum::extract::{OriginalUri, Path, Query, State};
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Redirect, Response};
use axum_extra::extract::CookieJar;
use serde::Deserialize;
use splat_db::admin::{self, DivisionOverview, OrganizationSettingsPatch, SeasonOverview};
use splat_db::placement::{self, PlacementRow};
use splat_db::standings::{SeasonWithDivisions, list_seasons_with_divisions};
use splat_db::{Error, League, SeasonStatus, UserRef, season};
use std::collections::HashMap;
use uuid::Uuid;

use crate::auth::{Role, current_organization, require_role};
use crate::pages::{Viewer, viewer_of};
use crate::{AppError, AppState, render};

/// Erreur métier du service → message affichable ; introuvable → 404 ; erreur SQL → 500.
fn svc<T>(r: splat_db::Result<T>) -> Result<Result<T, String>, AppError> {
    match r {
        Ok(v) => Ok(Ok(v)),
        Err(Error::Sqlx(e)) => Err(e.into()),
        Err(e @ (Error::SeasonNotFound | Error::DivisionNotFound | Error::LeagueNotFound | Error::OrganizationNotFound)) => {
            Err(AppError::status(StatusCode::NOT_FOUND, e.to_string()))
        }
        Err(e) => Ok(Err(e.to_string())),
    }
}

fn uuid(raw: &str) -> Result<Uuid, AppError> {
    raw.parse().map_err(|_| AppError::status(StatusCode::NOT_FOUND, "Page introuvable"))
}

/// Page GET parente d'une route POST : cible du retour après relecture silencieuse des rôles
/// (une route POST seule renverrait 405 au retour de Discord). Garde les `n` premiers segments.
fn parent(uri: &Uri, n: usize) -> Uri {
    let path: Vec<&str> = uri.path().split('/').take(n + 1).collect();
    path.join("/").parse().expect("chemin valide")
}

fn page(status: StatusCode, t: &impl Template) -> Response {
    (status, render(t)).into_response()
}

// ---------- /admin ----------

#[derive(Template)]
#[template(path = "admin/index.html")]
struct Index {
    user: Option<Viewer>,
    is_admin: bool,
    seasons: Vec<SeasonWithDivisions>,
}

pub async fn index(State(state): State<AppState>, jar: CookieJar, OriginalUri(uri): OriginalUri) -> Result<Response, AppError> {
    let user = require_role(&state, &jar, &uri, Role::Staff).await?;
    let org = current_organization(&state).await?;
    let seasons = list_seasons_with_divisions(&state.db, org.id)
        .await?
        .into_iter()
        .filter(|s| matches!(s.status, SeasonStatus::Registration | SeasonStatus::Running))
        .collect();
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
    league_id: String,
    name: String,
    first_monday: String,
    catchup_weeks: String,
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
    let form = SeasonForm { catchup_weeks: "1".into(), ..Default::default() };
    saisons_page(&state, viewer_of(&state, user.clone()).await?, form, None).await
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
        Err(msg) => saisons_page(&state, viewer_of(&state, user.clone()).await?, SeasonForm::default(), Some(msg)).await,
    }
}

pub async fn season_post(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Form(f): Form<SeasonForm>,
) -> Result<Response, AppError> {
    let user = require_role(&state, &jar, &uri, Role::Admin).await?;
    let result = match (f.league_id.parse::<Uuid>(), f.catchup_weeks.parse::<i32>()) {
        (Ok(league), Ok(catchup)) => svc(admin::create_season(&state.db, league, &f.name, f.first_monday.trim(), catchup).await)?,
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
    error: Option<String>,
}

#[derive(Template)]
#[template(path = "admin/season.html")]
struct SeasonPage {
    user: Option<Viewer>,
    overview: SeasonOverview,
    divisions: Vec<DivisionView>,
    transitions: Vec<(&'static str, &'static str)>,
    error: Option<String>,
}

#[derive(Deserialize, Default)]
pub struct SeasonQuery {
    division: Option<String>,
    q: Option<String>,
}

/// Saison de l'organisation courante ou 404.
async fn overview(state: &AppState, season_id: &str) -> Result<SeasonOverview, AppError> {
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
            error: error.as_ref().filter(|e| e.1 == Some(o.division.id)).map(|e| e.0.clone()),
        });
    }
    let transitions = match overview.season.status {
        SeasonStatus::Draft => vec![("registration", "Ouvrir les inscriptions")],
        SeasonStatus::Registration => vec![("draft", "Repasser en brouillon"), ("running", "Démarrer la saison")],
        _ => vec![],
    };
    let error = error.filter(|e| e.1.is_none()).map(|e| e.0);
    let failed = error.is_some() || divisions.iter().any(|d| d.error.is_some());
    let status = if failed { StatusCode::BAD_REQUEST } else { StatusCode::OK };
    Ok(page(status, &SeasonPage { user: Some(user), overview, divisions, transitions, error }))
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
    let sid = overview(&state, &id).await?.season.id;
    let to = match f.to.as_str() {
        "draft" => SeasonStatus::Draft,
        "registration" => SeasonStatus::Registration,
        "running" => SeasonStatus::Running,
        _ => return Err(AppError::status(StatusCode::BAD_REQUEST, "Statut inconnu")),
    };
    outcome(&state, viewer_of(&state, user.clone()).await?, &id, None, admin::set_season_status(&state.db, sid, to).await).await
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct DivisionCreateForm {
    name: String,
    rank: String,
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
    let Ok(rank) = f.rank.trim().parse::<i32>() else {
        let e = Some(("Le rang doit être un entier ≥ 1.".to_string(), None));
        return season_page(&state, viewer_of(&state, user.clone()).await?, &id, SeasonQuery::default(), e).await;
    };
    outcome(
        &state,
        viewer_of(&state, user.clone()).await?,
        &id,
        None,
        admin::create_division(&state.db, sid, &f.name, rank).await,
    )
    .await
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct DivisionForm {
    name: Option<String>,
    rank: Option<String>,
    confirm: Option<String>,
    op: Option<String>,
    user_id: Option<String>,
}

/// POST /admin/saisons/{id}/divisions/{division}/{action} : modifier, supprimer, generer, effacer, referents.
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
        "effacer" => {
            if f.confirm.is_none() {
                let e = invalid("Cochez la case de confirmation pour effacer le calendrier.");
                return season_page(&state, user, &id, Default::default(), e).await;
            }
            outcome(&state, user, &id, Some(did), admin::clear_division_schedule(db, did).await).await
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

// ---------- /admin/saisons/{id}/placement ----------

struct PlacementTeam {
    row: PlacementRow,
    /// Division choisie (UUID) ou chaîne vide : « À placer ».
    chosen: String,
    editable: bool,
}

struct PlacementColumn {
    id: Uuid,
    rank: i32,
    name: String,
    has_schedule: bool,
    teams: Vec<PlacementTeam>,
}

#[derive(Template)]
#[template(path = "admin/placement.html")]
struct PlacementPage {
    user: Option<Viewer>,
    overview: SeasonOverview,
    columns: Vec<PlacementColumn>,
    unplaced: Vec<PlacementTeam>,
    /// Divisions sans calendrier : les seules destinations possibles.
    open_divisions: Vec<(Uuid, String)>,
    has_editable: bool,
    error: Option<String>,
    saved: bool,
}

async fn placement_page(
    state: &AppState,
    user: Viewer,
    season_id: &str,
    chosen: &HashMap<Uuid, String>,
    error: Option<String>,
    saved: bool,
) -> Result<Response, AppError> {
    let overview = overview(state, season_id).await?;
    let board = svc(placement::placement_board(&state.db, overview.season.id).await)?
        .map_err(|e| AppError::status(StatusCode::NOT_FOUND, e))?;
    let team = |row: PlacementRow, editable: bool, current: Option<Uuid>| {
        let chosen =
            chosen.get(&row.season_team_id).cloned().unwrap_or_else(|| current.map(|d| d.to_string()).unwrap_or_default());
        PlacementTeam { row, chosen, editable }
    };
    let open_divisions = board.divisions.iter().filter(|d| !d.has_schedule).map(|d| (d.id, d.name.clone())).collect();
    let columns: Vec<PlacementColumn> = board
        .divisions
        .into_iter()
        .map(|d| PlacementColumn {
            teams: d.teams.into_iter().map(|r| team(r, !d.has_schedule, Some(d.id))).collect(),
            id: d.id,
            rank: d.rank,
            name: d.name,
            has_schedule: d.has_schedule,
        })
        .collect();
    let unplaced: Vec<PlacementTeam> = board.unplaced.into_iter().map(|r| team(r, true, None)).collect();
    let has_editable = !unplaced.is_empty() || columns.iter().any(|c| !c.has_schedule && !c.teams.is_empty());
    let status = if error.is_some() { StatusCode::BAD_REQUEST } else { StatusCode::OK };
    let t = PlacementPage { user: Some(user), overview, columns, unplaced, open_divisions, has_editable, error, saved };
    Ok(page(status, &t))
}

pub async fn placement(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<String>,
    Query(q): Query<SavedQuery>,
) -> Result<Response, AppError> {
    let user = require_role(&state, &jar, &uri, Role::Admin).await?;
    placement_page(&state, viewer_of(&state, user.clone()).await?, &id, &HashMap::new(), None, q.saved.is_some()).await
}

/// Champs `team_{season_team_id}` = UUID de division, ou vide pour « À placer ».
pub async fn placement_post(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<String>,
    Form(fields): Form<Vec<(String, String)>>,
) -> Result<Response, AppError> {
    let user = require_role(&state, &jar, &uri, Role::Admin).await?;
    let sid = overview(&state, &id).await?.season.id;
    let bad = || AppError::status(StatusCode::BAD_REQUEST, "Affectation invalide");
    let mut assignments = vec![];
    let mut chosen = HashMap::new();
    for (key, value) in fields {
        let Some(team) = key.strip_prefix("team_") else { continue };
        let team: Uuid = team.parse().map_err(|_| bad())?;
        let division = match value.as_str() {
            "" => None,
            v => Some(v.parse::<Uuid>().map_err(|_| bad())?),
        };
        chosen.insert(team, value);
        assignments.push((team, division));
    }
    let error = match placement::assign_season_teams(&state.db, sid, &assignments).await {
        Ok(()) => return Ok(Redirect::to(&format!("/admin/saisons/{id}/placement?saved=1")).into_response()),
        Err(Error::RosterTooSmall { season_team_id, size }) => {
            let board = placement::placement_board(&state.db, sid).await?;
            let name = board
                .divisions
                .iter()
                .flat_map(|d| &d.teams)
                .chain(&board.unplaced)
                .find(|t| t.season_team_id == season_team_id)
                .map_or_else(|| season_team_id.to_string(), |t| t.team_name.clone());
            format!("L'équipe « {name} » n'a que {size} joueur(s) actif(s) : placement impossible (4 minimum).")
        }
        Err(e) => svc::<()>(Err(e))?.unwrap_err(),
    };
    placement_page(&state, viewer_of(&state, user.clone()).await?, &id, &chosen, Some(error), false).await
}
