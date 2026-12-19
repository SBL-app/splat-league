//! Back-office `/admin` : réglages, saisons, divisions, référents, calendrier. Handlers minces : tout passe par `splat_db`.

use askama::Template;
use axum::Form;
use axum::extract::{OriginalUri, Path, Query, State};
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Redirect, Response};
use axum_extra::extract::CookieJar;
use serde::Deserialize;
use splat_core::splatoon::{Mode, STAGES};
use splat_db::admin::{self, DivisionOverview, OrganizationSettingsPatch, SeasonOverview};
use splat_db::placement::{self, PlacementRow};
use splat_db::preseason::{self, PreseasonConfig};
use splat_db::preseason_placement::{self as preseason_placement, PreseasonMatchStatus, PreseasonTeamDetail};
use splat_db::standings::{SeasonWithDivisions, list_seasons_with_divisions};
use splat_db::week_config::{self, WeekConfig, WeekConfigState, WeekPool};
use splat_db::{Error, League, SeasonStatus, UserRef, WeekKind, season};
use std::collections::HashMap;
use uuid::Uuid;

use crate::auth::{Role, current_organization, require_role};
use crate::pages::{Viewer, viewer_of};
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
    preseason: PreseasonView,
    error: Option<String>,
}

struct PreseasonRoundView {
    index: i32,
    starts: String,
    generated: bool,
    locked: bool,
    /// Une ronde suivante est générée : régénération refusée.
    later: bool,
    /// Prochaine ronde à générer.
    next: bool,
}

/// Configuration et rondes de la pré-saison (#25).
struct PreseasonView {
    config: Option<PreseasonConfig>,
    team_count: usize,
    /// ⌈log₂ N⌉ (`suggested_swiss_rounds`).
    suggested: usize,
    /// ⌈rondes / 2⌉ pour les rondes configurées, ou suggérées.
    default_min: usize,
    rounds: Vec<PreseasonRoundView>,
}

async fn preseason_view(state: &AppState, season_id: Uuid) -> Result<PreseasonView, AppError> {
    use splat_core::swiss::seeding::{default_min_preseason_matches, suggested_swiss_rounds};
    let a = preseason::preseason_admin(&state.db, season_id).await?;
    let tz = current_organization(state).await?.timezone;
    let suggested = suggested_swiss_rounds(a.team_count);
    let mut previous_generated = true;
    let last_generated = a.rounds.iter().filter(|r| r.generated).map(|r| r.index).max().unwrap_or(0);
    let rounds = a
        .rounds
        .iter()
        .map(|r| {
            let next = !r.generated && previous_generated;
            previous_generated = r.generated;
            PreseasonRoundView {
                index: r.index,
                starts: fmt_date(&r.starts_at, &tz),
                generated: r.generated,
                locked: r.locked,
                later: r.index < last_generated,
                next,
            }
        })
        .collect();
    let default_min = default_min_preseason_matches(a.config.as_ref().map_or(suggested, |c| c.rounds as usize));
    Ok(PreseasonView { config: a.config, team_count: a.team_count, suggested, default_min, rounds })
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
    let preseason = preseason_view(state, overview.season.id).await?;
    Ok(page(status, &SeasonPage { user: Some(user), overview, divisions, transitions, preseason, error }))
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

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct PreseasonForm {
    enabled: Option<String>,
    rounds: String,
    first_monday: String,
    required: Option<String>,
    min_matches: String,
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
        (Some(_), Ok(rounds), Ok(min_matches)) => Some(PreseasonConfig {
            rounds,
            first_monday: f.first_monday.trim().into(),
            required: f.required.is_some(),
            min_matches,
        }),
        _ => {
            let e = Some(("Nombre de rondes et minimum de matchs : nombres entiers attendus.".to_string(), None));
            return season_page(&state, user, &id, SeasonQuery::default(), e).await;
        }
    };
    outcome(&state, user, &id, None, preseason::set_preseason_config(&state.db, sid, config.as_ref()).await).await
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct RoundForm {
    op: String,
}

/// POST /admin/saisons/{id}/pre-saison/rondes/{ronde} : `op` = generer (la ronde 1 crée d'abord le conteneur) ou
/// regenerer.
pub async fn preseason_round_post(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path((id, round)): Path<(String, String)>,
    Form(f): Form<RoundForm>,
) -> Result<Response, AppError> {
    let user = require_role(&state, &jar, &parent(&uri, 3), Role::Admin).await?;
    let sid = overview(&state, &id).await?.season.id;
    let round: i32 = round.parse().map_err(|_| AppError::status(StatusCode::NOT_FOUND, "Page introuvable"))?;
    let db = &state.db;
    let r = match f.op.as_str() {
        "regenerer" => preseason::regenerate_preseason_round(db, sid, round, Default::default()).await.map(|_| ()),
        "generer" => {
            async {
                if round == 1 {
                    preseason::create_preseason(db, sid).await?;
                }
                preseason::generate_preseason_round(db, sid, round, Default::default()).await.map(|_| ())
            }
            .await
        }
        _ => return Err(AppError::status(StatusCode::BAD_REQUEST, "Opération inconnue")),
    };
    outcome(&state, viewer_of(&state, user.clone()).await?, &id, None, r).await
}

// ---------- /admin/saisons/{id}/placement ----------

struct PlacementTeam {
    row: PlacementRow,
    /// Division choisie (UUID) ou chaîne vide : « À placer ».
    chosen: String,
    editable: bool,
    /// Raison de non-éligibilité (libellé de core), saison avec pré-saison.
    ineligible: Option<String>,
    forced: bool,
}

struct PlacementColumn {
    id: Uuid,
    rank: i32,
    name: String,
    has_schedule: bool,
    /// Taille saisie pour la proposition.
    size: String,
    teams: Vec<PlacementTeam>,
}

#[derive(Template)]
#[template(path = "admin/placement.html")]
struct PlacementPage {
    user: Option<Viewer>,
    overview: SeasonOverview,
    columns: Vec<PlacementColumn>,
    unplaced: Vec<PlacementTeam>,
    ineligible: Vec<PlacementTeam>,
    /// Divisions sans calendrier : les seules destinations possibles.
    open_divisions: Vec<(Uuid, String)>,
    has_editable: bool,
    /// Pré-saison configurée : proposition et éligibilité ; créée : panneau de détail.
    has_preseason: bool,
    preseason_created: bool,
    proposed: bool,
    detail: Option<PreseasonTeamDetail>,
    error: Option<String>,
    saved: bool,
}

/// Paramètres de l'écran : `saved`, `equipe` (panneau de détail), `taille_{division}` (proposition).
#[derive(Default)]
struct PlacementQuery {
    saved: bool,
    detail: Option<Uuid>,
    sizes: HashMap<Uuid, String>,
}

async fn placement_page(
    state: &AppState,
    user: Viewer,
    season_id: &str,
    chosen: &HashMap<Uuid, String>,
    q: PlacementQuery,
    mut error: Option<String>,
) -> Result<Response, AppError> {
    let overview = overview(state, season_id).await?;
    let sid = overview.season.id;
    let board = svc(placement::placement_board(&state.db, sid).await)?.map_err(|e| AppError::status(StatusCode::NOT_FOUND, e))?;
    let ps = preseason::preseason_admin(&state.db, sid).await?;
    let open: Vec<Uuid> = board.divisions.iter().filter(|d| !d.has_schedule).map(|d| d.id).collect();

    // Proposition (#22) : ne fait que préremplir les listes, rien n'est écrit sans « Enregistrer ».
    let mut proposal = None;
    let (mut ineligible, mut forced) = (HashMap::new(), vec![]);
    if ps.config.is_some() {
        let proposed = !q.sizes.is_empty();
        let sizes: Option<Vec<usize>> =
            open.iter().map(|d| if proposed { q.sizes.get(d)?.trim().parse().ok() } else { None }).collect();
        match (proposed, sizes) {
            (true, None) => error = Some("Taille de chaque division : nombre entier ≥ 1 attendu.".into()),
            (_, sizes) => {
                match svc(preseason_placement::propose_season_placement(&state.db, sid, &sizes.unwrap_or_default()).await)? {
                    Ok(p) => {
                        ineligible = p.ineligible.iter().cloned().collect();
                        proposal = proposed.then_some(p);
                    }
                    Err(e) => error = Some(e),
                }
            }
        }
        forced = preseason_placement::preseason_forced_teams(&state.db, sid).await?;
    }
    let proposed_division: HashMap<Uuid, String> = proposal
        .iter()
        .flat_map(|p| p.divisions.iter().zip(&open).flat_map(|(teams, d)| teams.iter().map(move |t| (*t, d.to_string()))))
        .collect();

    let detail = match q.detail {
        None => None,
        Some(team) => match preseason_placement::preseason_team_detail(&state.db, sid, team).await {
            Ok(d) => Some(d),
            Err(Error::UnknownSeasonTeam(_)) => return Err(AppError::status(StatusCode::NOT_FOUND, "équipe introuvable")),
            Err(e) => svc(Err(e))?.map_err(|e| AppError::status(StatusCode::NOT_FOUND, e))?,
        },
    };

    let mut columns: Vec<PlacementColumn> = vec![];
    let (mut unplaced, mut ineligible_col) = (vec![], vec![]);
    let mut pending = vec![];
    for d in board.divisions {
        for row in d.teams {
            pending.push((row, Some(d.id), !d.has_schedule));
        }
        let size = q.sizes.get(&d.id).cloned().unwrap_or_default();
        columns.push(PlacementColumn { id: d.id, rank: d.rank, name: d.name, has_schedule: d.has_schedule, size, teams: vec![] });
    }
    pending.extend(board.unplaced.into_iter().map(|r| (r, None, true)));
    for (row, current, editable) in pending {
        let id = row.season_team_id;
        let chosen = match (editable, chosen.get(&id)) {
            (true, Some(c)) => c.clone(),
            (true, None) if proposal.is_some() => proposed_division.get(&id).cloned().unwrap_or_default(),
            _ => current.map(|d| d.to_string()).unwrap_or_default(),
        };
        let team =
            PlacementTeam { row, editable, ineligible: ineligible.get(&id).cloned(), forced: forced.contains(&id), chosen };
        let column = if editable { team.chosen.parse().ok() } else { current };
        match column.and_then(|c: Uuid| columns.iter_mut().find(|col| col.id == c)) {
            Some(col) => col.teams.push(team),
            None if team.ineligible.is_some() => ineligible_col.push(team),
            None => unplaced.push(team),
        }
    }
    let open_divisions = columns.iter().filter(|c| !c.has_schedule).map(|c| (c.id, c.name.clone())).collect();
    let has_editable = columns.iter().flat_map(|c| &c.teams).chain(&unplaced).chain(&ineligible_col).any(|t| t.editable);
    let status = if error.is_some() { StatusCode::BAD_REQUEST } else { StatusCode::OK };
    let t = PlacementPage {
        user: Some(user),
        overview,
        columns,
        unplaced,
        ineligible: ineligible_col,
        open_divisions,
        has_editable,
        has_preseason: ps.config.is_some(),
        preseason_created: !ps.rounds.is_empty(),
        proposed: proposal.is_some(),
        detail,
        error,
        saved: q.saved,
    };
    Ok(page(status, &t))
}

pub async fn placement(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<String>,
    Query(params): Query<Vec<(String, String)>>,
) -> Result<Response, AppError> {
    let user = require_role(&state, &jar, &uri, Role::Admin).await?;
    let mut q = PlacementQuery::default();
    for (key, value) in params {
        match (key.as_str(), key.strip_prefix("taille_")) {
            ("saved", _) => q.saved = true,
            ("equipe", _) => q.detail = Some(uuid(&value)?),
            (_, Some(d)) => _ = q.sizes.insert(uuid(d)?, value),
            _ => {}
        }
    }
    placement_page(&state, viewer_of(&state, user.clone()).await?, &id, &HashMap::new(), q, None).await
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct EligibilityForm {
    forcer: String,
}

/// POST /admin/saisons/{id}/placement/eligibilite/{season_team} : `forcer` = 1 (forcer) ou 0 (annuler, US 19).
pub async fn eligibility_post(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path((id, team)): Path<(String, String)>,
    Form(f): Form<EligibilityForm>,
) -> Result<Response, AppError> {
    let user = require_role(&state, &jar, &parent(&uri, 4), Role::Admin).await?;
    let sid = overview(&state, &id).await?.season.id;
    let team = uuid(&team)?;
    let r = preseason_placement::set_preseason_eligibility_override(&state.db, sid, team, f.forcer == "1", user.id).await;
    let error = match r {
        Ok(()) => return Ok(Redirect::to(&format!("/admin/saisons/{id}/placement")).into_response()),
        Err(Error::UnknownSeasonTeam(_)) => return Err(AppError::status(StatusCode::NOT_FOUND, "équipe introuvable")),
        Err(Error::RosterTooSmall { size, .. }) => format!(
            "Roster de {size} joueur(s) : le forçage ne contourne pas le minimum de {} joueurs.",
            splat_core::roster::ROSTER_MIN
        ),
        Err(e) => svc::<()>(Err(e))?.unwrap_err(),
    };
    placement_page(&state, viewer_of(&state, user.clone()).await?, &id, &HashMap::new(), PlacementQuery::default(), Some(error))
        .await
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
    placement_page(&state, viewer_of(&state, user.clone()).await?, &id, &chosen, PlacementQuery::default(), Some(error)).await
}

// ---------- /admin/saisons/{id}/semaines ----------

/// `lun. 12/01 à 21:00`, dans le fuseau de l'organisation.
fn fmt_date(ts: &splat_db::Ts, tz: &str) -> String {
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
    let status = week_config::season_weeks_config_status(&state.db, overview.season.id).await?;
    let now = jiff::Timestamp::now();
    let weeks = status
        .iter()
        .map(|w| WeekRow {
            index: w.index,
            starts: fmt_date(&w.starts_at, &tz),
            ends: fmt_date(&w.ends_at, &tz),
            kind: week_kind_label(w.kind),
            state: match w.state {
                WeekConfigState::Configured => "configurée",
                WeekConfigState::Partial => "partielle",
                WeekConfigState::Missing => "à faire",
            },
            warn: w.kind == WeekKind::Regular && w.state != WeekConfigState::Configured && w.ends_at.to_jiff() > now,
        })
        .collect();
    Ok(page(StatusCode::OK, &SemainesPage { user: Some(viewer_of(&state, user).await?), overview, weeks, saved: q.saved }))
}

fn week_kind_label(k: WeekKind) -> &'static str {
    match k {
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
        let modes = [Mode::SZ, Mode::TC, Mode::RM, Mode::CB, Mode::SZ, Mode::TC, Mode::RM];
        WeekForm {
            pickban: false,
            games: modes.iter().map(|m| (m.code().to_string(), String::new())).collect(),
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
    info: Option<String>,
    error: Option<String>,
}

async fn semaine_page(
    state: &AppState,
    user: Viewer,
    season_id: &str,
    index: &str,
    form: Option<WeekForm>,
    copy: bool,
    error: Option<String>,
) -> Result<Response, AppError> {
    let overview = overview(state, season_id).await?;
    let not_found = || AppError::status(StatusCode::NOT_FOUND, "semaine introuvable");
    let index: i32 = index.parse().map_err(|_| not_found())?;
    let tz = current_organization(state).await?.timezone;
    let status = week_config::season_weeks_config_status(&state.db, overview.season.id).await?;
    let current = status.iter().find(|w| w.index == index).ok_or_else(not_found)?;
    let previous = status.iter().find(|w| w.index == index - 1);
    let locked = week_config::season_week_locked(&state.db, overview.season.id, index).await?;
    let mut info = None;
    let form = match form {
        Some(f) => f,
        None if copy => {
            match previous.and_then(|p| p.config.as_ref()) {
                Some(c) => {
                    info = Some("Formulaire prérempli avec la semaine précédente : rien n'est enregistré tant que vous n'enregistrez pas.".to_string());
                    WeekForm::from_config(c)
                }
                None => {
                    info = Some("La semaine précédente n'est pas configurée : rien à copier.".to_string());
                    current.config.as_ref().map_or_else(WeekForm::blank, WeekForm::from_config)
                }
            }
        }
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
        kind: week_kind_label(current.kind),
        state: "",
        warn: false,
    };
    let status = if error.is_some() { StatusCode::BAD_REQUEST } else { StatusCode::OK };
    let t = SemainePage {
        user: Some(user),
        overview,
        week,
        pickban: form.pickban,
        games,
        stage_options: opts(stages, &form.game0_stage),
        bans_options: (0..=3).map(|n| (n, n.to_string() == form.bans)).collect(),
        pools,
        locked,
        has_previous: previous.is_some(),
        info,
        error,
    };
    Ok(page(status, &t))
}

pub async fn semaine(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path((id, index)): Path<(String, String)>,
    Query(q): Query<CopyQuery>,
) -> Result<Response, AppError> {
    let user = require_role(&state, &jar, &uri, Role::Admin).await?;
    semaine_page(&state, viewer_of(&state, user).await?, &id, &index, None, q.copier.is_some(), None).await
}

#[derive(Deserialize)]
pub struct CopyQuery {
    copier: Option<String>,
}

pub async fn semaine_post(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path((id, index)): Path<(String, String)>,
    Form(fields): Form<Vec<(String, String)>>,
) -> Result<Response, AppError> {
    let user = require_role(&state, &jar, &uri, Role::Admin).await?;
    let sid = overview(&state, &id).await?.season.id;
    let number: i32 = index.parse().map_err(|_| AppError::status(StatusCode::NOT_FOUND, "semaine introuvable"))?;
    let form = WeekForm::from_fields(&fields);
    let result = match form.to_config() {
        Err(msg) => Err(msg),
        Ok(config) => svc(week_config::set_season_week_config(&state.db, sid, number, &config).await)?.map(|_| ()),
    };
    match result {
        Ok(()) => Ok(Redirect::to(&format!("/admin/saisons/{id}/semaines?saved={number}")).into_response()),
        Err(msg) => semaine_page(&state, viewer_of(&state, user).await?, &id, &index, Some(form), false, Some(msg)).await,
    }
}
