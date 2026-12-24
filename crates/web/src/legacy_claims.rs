//! « C'était moi » : un joueur revendique un ancien pseudo, le staff décide depuis `/admin/a-traiter`.

use axum::Form;
use axum::extract::{OriginalUri, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum_extra::extract::CookieJar;
use serde::Deserialize;
use splat_db::legacy_claims::{self, ClaimInfo};
use splat_db::{Error, LegacyClaimStatus};
use uuid::Uuid;

use crate::auth::{Role, current_organization, require_role, require_user};
use crate::roles::safe_return_to;
use crate::{AppError, AppState, admin_queue, me, render};

/// Demande affichée (`/moi` et file du staff).
pub(crate) struct ClaimRow {
    pub id: Uuid,
    pub user_id: Uuid,
    /// Nom Discord, et pseudo en jeu s'il est déclaré.
    pub player: String,
    pub legacy_name: String,
    pub teams: String,
    pub status: LegacyClaimStatus,
}

pub(crate) fn claim_row(c: ClaimInfo) -> ClaimRow {
    ClaimRow {
        id: c.id,
        user_id: c.user_id,
        player: match c.in_game_name {
            Some(n) => format!("{} ({n})", c.discord_username),
            None => c.discord_username,
        },
        legacy_name: c.legacy_name,
        teams: c.teams,
        status: c.status,
    }
}

fn not_found() -> AppError {
    AppError::status(StatusCode::NOT_FOUND, "Page introuvable")
}

#[derive(Deserialize)]
pub struct ClaimForm {
    #[serde(rename = "returnTo", default)]
    return_to: String,
}

/// POST /moi/anciens-joueurs/{legacy_player_id}
pub async fn claim(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(raw): Path<String>,
    Form(f): Form<ClaimForm>,
) -> Result<Response, AppError> {
    let user = require_user(&state, &jar, &crate::admin::parent(&uri, 1)).await?;
    let id: i32 = raw.parse().map_err(|_| not_found())?;
    let org = current_organization(&state).await?;
    match legacy_claims::claim(&state.db, org.id, id, user.id).await {
        Ok(()) => Ok(Redirect::to(safe_return_to(Some(&f.return_to)).unwrap_or("/moi")).into_response()),
        Err(Error::LegacyPlayerNotFound) => Err(not_found()),
        Err(e @ (Error::LegacyPlayerLinked | Error::LegacyClaimLimit)) => {
            let body = me::page_with_claim_error(&state, user, e.to_string()).await?;
            Ok((StatusCode::UNPROCESSABLE_ENTITY, body).into_response())
        }
        Err(e) => Err(e.into()),
    }
}

/// POST /admin/a-traiter/anciens-joueurs/{claim_id}/{valider,refuser,annuler}
pub async fn decide(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path((raw, action)): Path<(String, String)>,
) -> Result<Response, AppError> {
    let user = require_role(&state, &jar, &crate::admin::parent(&uri, 2), Role::Staff).await?;
    let id: Uuid = raw.parse().map_err(|_| not_found())?;
    let to = match action.as_str() {
        "valider" => LegacyClaimStatus::Approved,
        "refuser" => LegacyClaimStatus::Rejected,
        "annuler" => LegacyClaimStatus::Pending,
        _ => return Err(not_found()),
    };
    let org = current_organization(&state).await?;
    match legacy_claims::decide(&state.db, org.id, id, user.id, to).await {
        Ok(()) => Ok(Redirect::to("/admin/a-traiter#queue-claims").into_response()),
        Err(e @ Error::LegacyClaimNotFound) => Err(AppError::status(StatusCode::NOT_FOUND, e.to_string())),
        Err(e @ Error::LegacyPlayerLinked) => {
            let t = admin_queue::page_with_claim_error(&state, user, e.to_string()).await?;
            Ok((StatusCode::UNPROCESSABLE_ENTITY, render(&t)).into_response())
        }
        Err(e) => Err(e.into()),
    }
}
