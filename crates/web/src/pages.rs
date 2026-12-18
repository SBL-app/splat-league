use askama::Template;
use axum_extra::extract::CookieJar;
use splat_db::players::current_in_game_name;

use crate::auth::{User, get_user};
use crate::{AppError, AppState};

#[derive(Template)]
#[template(path = "error.html")]
pub struct ErrorPage {
    pub user: Option<Viewer>,
    pub title: String,
    pub details: String,
}

/// Utilisateur affiché dans l'en-tête ; `needs_name` déclenche le bandeau « Déclare ton pseudo en jeu ».
#[derive(Debug, Clone)]
pub struct Viewer {
    pub name: String,
    pub needs_name: bool,
    /// Affichage seulement (entrée « Admin ») : l'accès reste protégé par `require_role`.
    pub staff: bool,
}

pub(crate) async fn viewer_of(state: &AppState, user: User) -> Result<Viewer, AppError> {
    let mut conn = state.db.acquire().await?;
    let current = current_in_game_name(&mut conn, user.id, jiff::Timestamp::now()).await?;
    let staff = user.roles.staff;
    Ok(Viewer { name: user.discord_username, needs_name: current.is_none(), staff })
}

pub(crate) async fn username(state: &AppState, jar: &CookieJar) -> Result<Option<Viewer>, AppError> {
    match get_user(state, jar).await? {
        Some(u) => Ok(Some(viewer_of(state, u).await?)),
        None => Ok(None),
    }
}
