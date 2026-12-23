//! Anciennes adresses du site : redirections permanentes (301) et retrait de son service worker.

use axum::Router;
use axum::extract::{Path, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use splat_db::legacy::{LegacyEntity, resolve_legacy_id};

use crate::auth::current_organization;
use crate::{AppError, AppState};

/// `axum::response::Redirect::permanent` renvoie 308 ; l'ancien site répondait 301.
fn moved(to: String) -> Response {
    (StatusCode::MOVED_PERMANENTLY, [(header::LOCATION, to)]).into_response()
}

fn fixed(to: &'static str) -> impl Fn() -> std::future::Ready<Response> + Clone {
    move || std::future::ready(moved(to.into()))
}

/// À garder tant que des visiteurs de l'ancien site peuvent revenir : un 404 laisse l'ancien service worker en place.
async fn service_worker() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8"), (header::CACHE_CONTROL, "no-cache")],
        include_str!("../assets/legacy-sw.js"),
    )
}

fn not_found() -> AppError {
    AppError::status(StatusCode::NOT_FOUND, "Page introuvable")
}

/// `{id}` entier présent dans `legacy_ids`, sinon 404 (un lien cassé n'est pas masqué).
async fn by_entity(state: &AppState, id: &str, entity: LegacyEntity, base: &str) -> Result<Response, AppError> {
    let legacy_id = id.parse::<i32>().map_err(|_| not_found())?;
    let org = current_organization(state).await?;
    let new_id = resolve_legacy_id(&state.db, org.id, entity, legacy_id).await?.ok_or_else(not_found)?;
    Ok(moved(format!("{base}/{new_id}")))
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/home", get(fixed("/")))
        .route("/sw.js", get(service_worker))
        .route("/seasons", get(fixed("/saisons")))
        .route("/events", get(fixed("/saisons")))
        .route("/teams", get(fixed("/equipes")))
        .route(
            "/season/{id}",
            get(|State(s): State<AppState>, Path(id): Path<String>| async move {
                by_entity(&s, &id, LegacyEntity::Season, "/saisons").await
            }),
        )
        // Pas d'équivalent un à un de l'ancien « évènement » : liste des saisons, identifiant seulement validé.
        .route(
            "/event/{id}",
            get(|Path(id): Path<String>| async move {
                id.parse::<i32>().map_err(|_| not_found())?;
                Ok::<_, AppError>(moved("/saisons".into()))
            }),
        )
        .route(
            "/division/{id}",
            get(|State(s): State<AppState>, Path(id): Path<String>| async move {
                by_entity(&s, &id, LegacyEntity::Division, "/divisions").await
            }),
        )
        .route(
            "/team/{id}",
            get(|State(s): State<AppState>, Path(id): Path<String>| async move {
                by_entity(&s, &id, LegacyEntity::Team, "/equipes").await
            }),
        )
        .route(
            "/player/{id}",
            get(|State(s): State<AppState>, Path(id): Path<String>| async move {
                by_entity(&s, &id, LegacyEntity::User, "/joueurs").await
            }),
        )
}
