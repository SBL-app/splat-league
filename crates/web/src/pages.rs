use askama::Template;
use axum::extract::{OriginalUri, State};
use axum::response::Html;
use axum_extra::extract::CookieJar;

use crate::auth::{Role, get_user, require_role};
use crate::{AppError, AppState, render};

#[derive(Template)]
#[template(path = "error.html")]
pub struct ErrorPage {
    pub user: Option<String>,
    pub title: String,
    pub details: String,
}

#[derive(Template)]
#[template(path = "admin.html")]
struct Admin {
    user: Option<String>,
}

pub(crate) async fn username(state: &AppState, jar: &CookieJar) -> Result<Option<String>, AppError> {
    Ok(get_user(state, jar).await?.map(|u| u.discord_username))
}

pub async fn admin(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
) -> Result<Html<String>, AppError> {
    let user = require_role(&state, &jar, &uri, Role::Staff).await?;
    Ok(render(&Admin { user: Some(user.discord_username) }))
}
