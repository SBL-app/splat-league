use askama::Template;
use axum::extract::{OriginalUri, Path, State};
use axum::http::StatusCode;
use axum::response::Html;
use axum_extra::extract::CookieJar;
use splat_db::standings::{DivisionStandings, SeasonWithDivisions, division_standings, list_seasons_with_divisions};
use uuid::Uuid;

use crate::auth::{Role, current_organization, get_user, require_role};
use crate::{AppError, AppState, render};

#[derive(Template)]
#[template(path = "error.html")]
pub struct ErrorPage {
    pub user: Option<Viewer>,
    pub title: String,
    pub details: String,
}

#[derive(Template)]
#[template(path = "home.html")]
struct Home {
    user: Option<Viewer>,
    organization: String,
    seasons: Vec<SeasonWithDivisions>,
}

#[derive(Template)]
#[template(path = "division.html")]
pub struct Division {
    pub user: Option<Viewer>,
    pub standings: DivisionStandings,
}

#[derive(Template)]
#[template(path = "admin.html")]
struct Admin {
    user: Option<Viewer>,
}

/// Utilisateur connecté tel qu'affiché par le gabarit (affichage seulement : l'accès reste protégé par `require_role`).
#[derive(Debug, Clone)]
pub struct Viewer {
    pub name: String,
    pub staff: bool,
}

impl std::fmt::Display for Viewer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.name)
    }
}

impl From<crate::auth::User> for Viewer {
    fn from(u: crate::auth::User) -> Self {
        Viewer { name: u.discord_username, staff: u.roles.staff }
    }
}

async fn username(state: &AppState, jar: &CookieJar) -> Result<Option<Viewer>, AppError> {
    Ok(get_user(state, jar).await?.map(Viewer::from))
}

pub async fn home(State(state): State<AppState>, jar: CookieJar) -> Result<Html<String>, AppError> {
    let org = current_organization(&state).await?;
    let seasons = list_seasons_with_divisions(&state.db, org.id).await?;
    Ok(render(&Home { user: username(&state, &jar).await?, organization: org.name, seasons }))
}

pub async fn division(State(state): State<AppState>, jar: CookieJar, Path(id): Path<String>) -> Result<Html<String>, AppError> {
    let standings = match id.parse::<Uuid>() {
        Ok(id) => division_standings(&state.db, id).await?,
        Err(_) => None,
    };
    let standings = standings.ok_or_else(|| AppError::status(StatusCode::NOT_FOUND, "Division introuvable"))?;
    Ok(render(&Division { user: username(&state, &jar).await?, standings }))
}

pub async fn admin(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
) -> Result<Html<String>, AppError> {
    let user = require_role(&state, &jar, &uri, Role::Staff).await?;
    Ok(render(&Admin { user: Some(user.into()) }))
}
