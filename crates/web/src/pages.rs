use askama::Template;
use axum::extract::{OriginalUri, State};
use axum::response::Html;
use axum_extra::extract::CookieJar;
use splat_db::players::current_in_game_name;

use crate::auth::{Role, User, get_user, require_role};
use crate::{AppError, AppState, render};

#[derive(Template)]
#[template(path = "error.html")]
pub struct ErrorPage {
    pub user: Option<Viewer>,
    pub title: String,
    pub details: String,
}

#[derive(Template)]
#[template(path = "admin.html")]
struct Admin {
    user: Option<Viewer>,
}

/// Utilisateur affiché dans l'en-tête ; `needs_name` déclenche le bandeau « Déclare ton pseudo en jeu ».
#[derive(Debug, Clone)]
pub struct Viewer {
    pub name: String,
    pub needs_name: bool,
}

pub(crate) async fn viewer_of(state: &AppState, user: User) -> Result<Viewer, AppError> {
    let mut conn = state.db.acquire().await?;
    let current = current_in_game_name(&mut conn, user.id, jiff::Timestamp::now()).await?;
    Ok(Viewer { name: user.discord_username, needs_name: current.is_none() })
}

pub(crate) async fn username(state: &AppState, jar: &CookieJar) -> Result<Option<Viewer>, AppError> {
    match get_user(state, jar).await? {
        Some(u) => Ok(Some(viewer_of(state, u).await?)),
        None => Ok(None),
    }
}

pub async fn admin(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
) -> Result<Html<String>, AppError> {
    let user = require_role(&state, &jar, &uri, Role::Staff).await?;
    Ok(render(&Admin { user: Some(viewer_of(&state, user).await?) }))
}
