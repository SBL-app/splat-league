//! Site web : rendu serveur (askama), fonctionne sans JavaScript.

extern crate self as splat_web;

pub mod admin;
mod admin_queue;
mod admin_seeding;
pub mod auth;
pub mod bracket;
mod challenges;
mod closing;
pub mod config;
mod legacy;
mod legacy_claims;
mod match_postpone;
mod match_score;
mod match_slots;
mod me;
pub mod nav;
mod pages;
mod preseason_weeks;
mod public;
pub mod roles;
pub mod session;
pub mod status;
mod team;
pub mod theme;
pub mod ui;

use std::sync::Arc;

use axum::Router;
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use splat_db::Db;

pub use config::Config;

#[derive(Clone)]
pub struct AppState {
    pub db: Db,
    pub config: Arc<Config>,
    pub http: reqwest::Client,
    /// Base de l'API Discord (remplacée par un double dans les tests).
    pub discord_api: String,
}

impl AppState {
    pub fn new(db: Db, config: Config) -> Self {
        AppState { db, config: Arc::new(config), http: reqwest::Client::new(), discord_api: "https://discord.com/api/v10".into() }
    }
}

/// Sonde de supervision (#40). Réponse publique : ni détail d'erreur, ni nom d'hôte, ni latence.
/// 200 si la base répond (ping et migrations en moins de 2 s au total) et qu'aucune migration embarquée n'est en attente, sinon 503.
async fn healthz(axum::extract::State(state): axum::extract::State<AppState>) -> Response {
    // Un seul délai pour les deux requêtes : le client du HEALTHCHECK coupe à 3 s.
    let (mut database_ok, mut migrations) = (false, None);
    let checks = async {
        if splat_db::ping(&state.db).await.is_ok() {
            database_ok = true;
            migrations = splat_db::migration_status(&state.db).await.ok();
        }
    };
    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), checks).await;
    let ok = migrations.is_some_and(|m| m.pending == 0);
    let body = serde_json::json!({
        "status": if ok { "ok" } else { "degraded" },
        "version": state.config.version,
        "commit": state.config.commit,
        "database": if database_ok { "ok" } else { "down" },
        "migrations": migrations,
    });
    let code = if ok { StatusCode::OK } else { StatusCode::SERVICE_UNAVAILABLE };
    (code, axum::Json(body)).into_response()
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/", get(public::home))
        .route("/saisons", get(public::seasons))
        .route("/saisons/{season_id}", get(public::season))
        .route("/divisions/{division_id}", get(public::division))
        .route("/matchs/{match_id}", get(public::match_detail))
        .route("/equipes", get(public::teams))
        .route("/equipes/{team_id}", get(public::team))
        .route("/joueurs/{user_id}", get(public::player))
        .route("/matchs/{match_id}/creneaux", post(match_slots::propose))
        .route("/matchs/{match_id}/creneaux/fixer", post(match_slots::set))
        .route("/matchs/{match_id}/creneaux/{slot_id}/accepter", post(match_slots::accept))
        .route("/matchs/{match_id}/creneaux/{slot_id}/retirer", post(match_slots::withdraw))
        .route("/matchs/{match_id}/score", post(match_score::submit))
        .route("/matchs/{match_id}/score/valider", post(match_score::confirm))
        .route("/matchs/{match_id}/score/contester", post(match_score::contest))
        .route("/matchs/{match_id}/reports", post(match_postpone::request))
        .route("/matchs/{match_id}/reports/{postponement_id}/accepter", post(match_postpone::accept))
        .route("/matchs/{match_id}/reports/{postponement_id}/refuser", post(match_postpone::refuse))
        .route("/moi", get(me::show).post(me::declare))
        .route("/moi/mouvements/{move_id}", post(me::respond_move))
        .route("/moi/anciens-joueurs/{legacy_player_id}", post(legacy_claims::claim))
        .route("/mon-equipe/nouvelle", get(team::new_show).post(team::new_post))
        .route("/mon-equipe/reinscription/{team_id}", get(team::reregister_show).post(team::reregister_post))
        .route("/mon-equipe/inscription/{id}", get(team::manage))
        .route("/mon-equipe/inscription/{id}/invitation", post(team::invite_create))
        .route("/mon-equipe/inscription/{id}/capitaine", post(team::captain_post))
        .route("/mon-equipe/inscription/{id}/retirer", post(team::remove_post))
        .route("/mon-equipe/inscription/{id}/quitter", post(team::leave_post))
        .route("/mon-equipe/inscription/{id}/mouvements/ajout", post(team::move_join_post))
        .route("/mon-equipe/inscription/{id}/mouvements/depart", post(team::move_leave_post))
        .route("/mon-equipe/inscription/{id}/defis", post(challenges::create))
        .route("/mon-equipe/inscription/{id}/defis/{challenge_id}/{action}", post(challenges::decide))
        .route("/inscriptions/{token}", get(team::link_show))
        .route("/invitations/{token}", get(team::invite_show).post(team::invite_accept))
        .route("/admin", get(admin::index))
        .route("/admin/organisation", get(admin::organisation).post(admin::organisation_post))
        .route("/admin/a-traiter", get(admin_queue::queue))
        .route("/admin/a-traiter/mouvements/{move_id}/valider", post(admin_queue::move_approve_post))
        .route("/admin/a-traiter/mouvements/{move_id}/refuser", post(admin_queue::move_reject_post))
        .route("/admin/a-traiter/anciens-joueurs/{claim_id}/{action}", post(legacy_claims::decide))
        .route("/admin/a-traiter/{match_id}", get(admin_queue::match_get))
        .route("/admin/a-traiter/{match_id}/valider", post(admin_queue::keep_post))
        .route("/admin/a-traiter/{match_id}/score", post(admin_queue::score_post))
        .route("/admin/a-traiter/{match_id}/forfait", post(admin_queue::forfeit_post))
        .route("/admin/a-traiter/{match_id}/reporter", post(admin_queue::staff_postpone_post))
        .route("/admin/a-traiter/{match_id}/parties", get(admin_queue::battles_get).post(admin_queue::battles_post))
        .route("/admin/a-traiter/reports/{postponement_id}/valider", post(admin_queue::postponement_approve))
        .route("/admin/a-traiter/reports/{postponement_id}/refuser", post(admin_queue::postponement_reject))
        .route("/admin/saisons", get(admin::saisons).post(admin::season_post))
        .route("/admin/saisons/ligues", post(admin::league_post))
        .route("/admin/saisons/{season_id}", get(admin::season))
        .route("/admin/saisons/{season_id}/placement", get(admin_seeding::seeding).post(admin_seeding::seeding_post))
        .route("/admin/saisons/{season_id}/pre-saison", get(preseason_weeks::show).post(admin::preseason_post))
        .route("/admin/saisons/{season_id}/pre-saison/semaines", post(preseason_weeks::create))
        .route(
            "/admin/saisons/{season_id}/pre-saison/semaines/{index}",
            get(preseason_weeks::maps).post(preseason_weeks::maps_post),
        )
        .route("/admin/saisons/{season_id}/pre-saison/semaines/{index}/{action}", post(preseason_weeks::action))
        .route("/admin/saisons/{season_id}/semaines", get(admin::semaines))
        .route("/admin/saisons/{season_id}/semaines/{index}", get(admin::semaine).post(admin::semaine_post))
        .route("/admin/saisons/{season_id}/liens", post(admin::link_create))
        .route("/admin/saisons/{season_id}/liens/{link_id}/annuler", post(admin::link_cancel))
        .route("/admin/saisons/{season_id}/statut", post(admin::status_post))
        .route("/admin/saisons/{season_id}/tournoi", post(admin::tournament_post))
        .route("/admin/saisons/{season_id}/cloture", get(closing::show))
        .route("/admin/saisons/{season_id}/cloture/departage", post(closing::tiebreak_post))
        .route("/admin/saisons/{season_id}/cloture/clore", post(closing::finish_post))
        .route("/admin/saisons/{season_id}/divisions", post(admin::division_create))
        .route("/admin/saisons/{season_id}/divisions/{division_id}/{action}", post(admin::division_action))
        .merge(legacy::routes())
        .route("/auth/discord", get(auth::start))
        .route("/auth/discord/callback", get(auth::callback))
        .route("/auth/logout", post(auth::logout))
        .route("/healthz", get(healthz))
        .route("/app.css", get(|| async { ([("content-type", "text/css; charset=utf-8")], include_str!("../assets/app.css")) }))
        .route("/admin-season.css", get(|| async { css(include_str!("../assets/admin-season.css")) }))
        .route("/admin-seeding.css", get(|| async { css(include_str!("../assets/admin-seeding.css")) }))
        .route(
            "/admin-seeding.js",
            get(|| async { ([("content-type", "text/javascript; charset=utf-8")], include_str!("../assets/admin-seeding.js")) }),
        )
        .route(
            "/team-hover.js",
            get(|| async { ([("content-type", "text/javascript; charset=utf-8")], include_str!("../assets/team-hover.js")) }),
        )
        .route("/fonts/{family}/{file}", get(font))
        .route("/img/{file}", get(image))
        .route("/img/stages/{file}", get(stage_image))
        .route("/favicon.ico", get(|| async { static_file("image/x-icon", include_bytes!("../assets/favicon.ico")) }))
        .route("/theme", post(theme::set_theme))
        .route("/mentions-legales", get(pages::legal_notice))
        .route("/confidentialite", get(pages::privacy))
        .route("/conditions-utilisation", get(pages::terms))
        .fallback(|| async { AppError::status(StatusCode::NOT_FOUND, "Page introuvable") })
        .layer(axum::middleware::from_fn(theme::context_layer))
        .with_state(state)
}

/// Polices embarquées dans le binaire ; le nom du fichier est dans l'URL, le cache peut être immuable.
macro_rules! woff2 {
    ($path:expr, $($known:literal),+ $(,)?) => {
        match $path {
            $($known => Some(include_bytes!(concat!("../assets/fonts/", $known)).as_slice()),)+
            _ => None,
        }
    };
}

async fn font(axum::extract::Path((family, file)): axum::extract::Path<(String, String)>) -> Response {
    let bytes: Option<&'static [u8]> = woff2!(
        format!("{family}/{file}").as_str(),
        "barlow/barlow-400-latin.woff2",
        "barlow/barlow-400-latin-ext.woff2",
        "barlow/barlow-500-latin.woff2",
        "barlow/barlow-500-latin-ext.woff2",
        "barlow/barlow-600-latin.woff2",
        "barlow/barlow-600-latin-ext.woff2",
        "barlow/barlow-700-latin.woff2",
        "barlow/barlow-700-latin-ext.woff2",
        "big-shoulders/big-shoulders-display-latin.woff2",
        "big-shoulders/big-shoulders-display-latin-ext.woff2",
    );
    let Some(bytes) = bytes else {
        return AppError::status(StatusCode::NOT_FOUND, "Page introuvable").into_response();
    };
    ([("content-type", "font/woff2"), ("cache-control", "public, max-age=31536000, immutable")], bytes).into_response()
}

/// Images embarquées dans le binaire (comme les polices : pas de dépendance ni de dossier à déployer).
async fn image(axum::extract::Path(file): axum::extract::Path<String>) -> Response {
    let bytes: &'static [u8] = match file.as_str() {
        "apple-touch-icon-180x180.png" => include_bytes!("../assets/img/apple-touch-icon-180x180.png"),
        _ => return AppError::status(StatusCode::NOT_FOUND, "Page introuvable").into_response(),
    };
    static_file("image/png", bytes)
}

/// Images des cartes (`STAGES`), embarquées ; un test vérifie que chaque carte a la sienne.
macro_rules! stage_png {
    ($id:expr, $($known:literal),+ $(,)?) => {
        match $id {
            $($known => Some(include_bytes!(concat!("../assets/img/stages/", $known, ".png")).as_slice()),)+
            _ => None,
        }
    };
}

async fn stage_image(axum::extract::Path(file): axum::extract::Path<String>) -> Response {
    let id = file.strip_suffix(".png").filter(|id| splat_core::splatoon::is_stage_id(id));
    #[rustfmt::skip]
    let bytes = id.and_then(|id| stage_png!(id,
        "urchin-underpass", "hammerhead-bridge", "scorch-gorge", "eeltail-alley", "undertow-spillway",
        "mincemeat-metalworks", "hagglefish-market", "sturgeon-shipyard", "mahi-mahi-resort", "inkblot-art-academy",
        "museum-d-alfonsino", "flounder-heights", "brinewater-springs", "manta-maria", "humpback-pump-track",
        "barnacle-and-dime", "crableg-capital", "shipshape-cargo-co", "robo-rom-en", "bluefin-depot",
        "marlin-airport", "lemuria-hub", "wahoo-world", "umami-ruins", "makomart",
    ));
    match bytes {
        Some(b) => ([("content-type", "image/png"), ("cache-control", "public, max-age=31536000, immutable")], b).into_response(),
        None => AppError::status(StatusCode::NOT_FOUND, "Page introuvable").into_response(),
    }
}

fn css(body: &'static str) -> Response {
    ([("content-type", "text/css; charset=utf-8")], body).into_response()
}

fn static_file(content_type: &'static str, bytes: &'static [u8]) -> Response {
    ([("content-type", content_type), ("cache-control", "public, max-age=86400")], bytes).into_response()
}

/// Sortie anticipée d'un handler : page d'erreur, redirection ou erreur interne (journalisée).
#[derive(Debug)]
pub enum AppError {
    Status(StatusCode, String),
    Redirect(String),
    Internal(anyhow::Error),
}

impl AppError {
    pub fn status(code: StatusCode, message: impl Into<String>) -> Self {
        AppError::Status(code, message.into())
    }
}

impl<E: Into<anyhow::Error>> From<E> for AppError {
    fn from(e: E) -> Self {
        AppError::Internal(e.into())
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let (code, details) = match self {
            AppError::Redirect(to) => return Redirect::to(&to).into_response(),
            AppError::Status(code, msg) => (code, msg),
            AppError::Internal(e) => {
                tracing::error!("{e:#}");
                (StatusCode::INTERNAL_SERVER_ERROR, "Une erreur inattendue est survenue.".into())
            }
        };
        let title = match code {
            StatusCode::NOT_FOUND => "Page introuvable".into(),
            StatusCode::FORBIDDEN => "Accès refusé".into(),
            c => format!("Erreur {}", c.as_u16()),
        };
        (code, render(&pages::ErrorPage { user: None, title, details })).into_response()
    }
}

pub(crate) fn render(t: &impl askama::Template) -> Html<String> {
    Html(t.render().unwrap_or_else(|e| {
        tracing::error!("rendu du gabarit : {e}");
        "Erreur de rendu".into()
    }))
}
