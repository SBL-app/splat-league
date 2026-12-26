//! Espace joueur : `/moi` (profil, pseudo en jeu daté).

use askama::Template;
use axum::Form;
use axum::extract::{OriginalUri, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum_extra::extract::CookieJar;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde::Deserialize;
use splat_db::Error;
use splat_db::SeasonStatus;
use splat_db::legacy_claims::{Suggestion, list_claims, suggestions};
use splat_db::moves::{moves_for_player, respond_to_move};
use splat_db::players::{declare_in_game_name, player_profile};
use splat_db::preseason_challenges::{ReceivedChallenge, challenges_for_user};
use splat_db::slots::open_slots_for_user;
use splat_db::teams::my_teams;
use uuid::Uuid;

use crate::auth::{User, current_organization, require_user};
use crate::legacy_claims::{ClaimRow, claim_row};
use crate::pages::{Viewer, viewer_of};
use crate::roles::safe_return_to;
use crate::team::{MoveRow, move_row};
use crate::{AppError, AppState, render};

const FORMAT_HELP: &str = "Format attendu : nom#1234 (1 à 10 caractères, puis # et 4 chiffres).";

struct SlotRow {
    match_id: Uuid,
    text: String,
}

struct Row {
    name: String,
    since: String,
}

struct TeamRow {
    name: String,
    season: String,
    status: SeasonStatus,
    is_captain: bool,
    manage_url: String,
}

struct RegisterRow {
    name: String,
    /// Déjà engagée : seuls les autres tournois ou saisons ouverts sont proposés.
    registered: bool,
    url: String,
}

#[derive(Template)]
#[template(path = "me.html")]
struct Me {
    user: Option<Viewer>,
    user_id: Uuid,
    discord_username: String,
    current: Option<String>,
    history: Vec<Row>,
    teams: Vec<TeamRow>,
    reregistrable: Vec<RegisterRow>,
    slots: Vec<SlotRow>,
    requests: Vec<MoveRow>,
    challenges: Vec<ReceivedChallenge>,
    move_error: Option<String>,
    return_to: String,
    value: String,
    error: Option<String>,
    notice: Option<&'static str>,
    format_help: &'static str,
    /// Anciens joueurs revendiqués, et pseudos proches à proposer.
    claims: Vec<ClaimRow>,
    suggestions: Vec<Suggestion>,
    claim_error: String,
}

/// `lun. 12/01 à 21:00`, dans le fuseau de l'organisation.
pub(crate) fn format_date(t: Timestamp, tz: &TimeZone) -> String {
    const DAYS: [&str; 7] = ["lun.", "mar.", "mer.", "jeu.", "ven.", "sam.", "dim."];
    let z = t.to_zoned_datetime(tz.clone());
    format!(
        "{} {:02}/{:02} à {:02}:{:02}",
        DAYS[z.weekday().to_monday_zero_offset() as usize],
        z.day(),
        z.month(),
        z.hour(),
        z.minute()
    )
}

#[derive(Deserialize)]
pub struct MeQuery {
    #[serde(rename = "returnTo")]
    return_to: Option<String>,
}

#[derive(Deserialize)]
pub struct DeclareForm {
    in_game_name: String,
    #[serde(rename = "returnTo", default)]
    return_to: String,
}

async fn build(
    state: &AppState,
    user: User,
    return_to: &str,
    value: String,
    error: Option<String>,
    notice: Option<&'static str>,
    move_error: Option<String>,
) -> Result<Me, AppError> {
    let profile = player_profile(&state.db, user.id).await?;
    let org = current_organization(state).await?;
    let tz = TimeZone::get(&org.timezone).unwrap_or(TimeZone::UTC);
    let (current, to_register) = my_teams(&state.db, user.id, org.id).await?;
    let registered: Vec<Uuid> = current.iter().map(|t| t.team_id).collect();
    let teams = current
        .into_iter()
        .map(|t| TeamRow {
            name: t.team_name,
            season: t.season_name,
            status: t.season_status,
            is_captain: t.is_captain,
            manage_url: format!("/mon-equipe/inscription/{}", t.season_team_id),
        })
        .collect();
    let reregistrable = to_register
        .into_iter()
        .map(|r| RegisterRow {
            registered: registered.contains(&r.team_id),
            name: r.team_name,
            url: format!("/mon-equipe/reinscription/{}", r.team_id),
        })
        .collect();
    let history =
        profile.history.iter().map(|h| Row { name: h.name.clone(), since: format_date(h.valid_from.to_jiff(), &tz) }).collect();
    let slots = open_slots_for_user(&state.db, user.id)
        .await?
        .into_iter()
        .map(|s| SlotRow {
            match_id: s.match_id,
            text: format!(
                "{} ({}) propose {}",
                s.proposer_name,
                s.team_name.unwrap_or_default(),
                format_date(s.starts_at.to_jiff(), &tz)
            ),
        })
        .collect();
    let requests = moves_for_player(&state.db, user.id).await?.into_iter().map(|m| move_row(m, &tz)).collect();
    let challenges = challenges_for_user(&state.db, user.id, Timestamp::now()).await?;
    let user_id = user.id;
    let claims = list_claims(&state.db, org.id, Some(user.id)).await?.into_iter().map(claim_row).collect();
    let suggestions = suggestions(&state.db, org.id, user.id).await?;
    Ok(Me {
        user: Some(viewer_of(state, user).await?),
        user_id,
        discord_username: profile.discord_username,
        current: profile.in_game_name,
        history,
        teams,
        reregistrable,
        slots,
        requests,
        challenges,
        move_error,
        return_to: safe_return_to(Some(return_to)).unwrap_or_default().to_string(),
        value,
        error,
        notice,
        format_help: FORMAT_HELP,
        claims,
        suggestions,
        claim_error: String::new(),
    })
}

async fn page(
    state: &AppState,
    user: User,
    return_to: &str,
    value: String,
    error: Option<String>,
    notice: Option<&'static str>,
    move_error: Option<String>,
) -> Result<Html<String>, AppError> {
    Ok(render(&build(state, user, return_to, value, error, notice, move_error).await?))
}

/// `/moi` réaffiché après le refus d'une demande « C'était moi ».
pub(crate) async fn page_with_claim_error(state: &AppState, user: User, error: String) -> Result<Html<String>, AppError> {
    let mut me = build(state, user, "", String::new(), None, None, None).await?;
    me.claim_error = error;
    Ok(render(&me))
}

/// GET /moi
pub async fn show(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Query(q): Query<MeQuery>,
) -> Result<Html<String>, AppError> {
    let user = require_user(&state, &jar, &uri).await?;
    page(&state, user, q.return_to.as_deref().unwrap_or(""), String::new(), None, None, None).await
}

/// POST /moi : même protection que la déconnexion (cookie `SameSite=Lax`, pas de jeton CSRF).
pub async fn declare(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Form(f): Form<DeclareForm>,
) -> Result<Response, AppError> {
    let user = require_user(&state, &jar, &uri).await?;
    match declare_in_game_name(&state.db, user.id, &f.in_game_name, Timestamp::now()).await {
        Ok(changed) => {
            if let Some(to) = safe_return_to(Some(&f.return_to)) {
                return Ok(Redirect::to(to).into_response());
            }
            let notice = if changed { "Pseudo en jeu enregistré." } else { "Pseudo en jeu inchangé." };
            Ok(page(&state, user, "", String::new(), None, Some(notice), None).await?.into_response())
        }
        Err(Error::InvalidInGameName(_)) => {
            let msg = format!("Pseudo en jeu invalide. {FORMAT_HELP}");
            let body = page(&state, user, &f.return_to, f.in_game_name, Some(msg), None, None).await?;
            Ok((StatusCode::UNPROCESSABLE_ENTITY, body).into_response())
        }
        Err(e) => Err(e.into()),
    }
}

#[derive(Deserialize)]
pub struct RespondForm {
    accept: bool,
}

/// POST /moi/mouvements/{move_id} : réponse du joueur à une demande d'ajout ou de transfert.
pub async fn respond_move(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(move_id): Path<String>,
    Form(f): Form<RespondForm>,
) -> Result<Response, AppError> {
    let user = require_user(&state, &jar, &crate::admin::parent(&uri, 1)).await?;
    let move_id: Uuid = move_id.parse().map_err(|_| AppError::status(StatusCode::NOT_FOUND, "Page introuvable"))?;
    match respond_to_move(&state.db, move_id, user.id, f.accept, Timestamp::now()).await {
        Ok(()) => Ok(Redirect::to("/moi").into_response()),
        Err(e @ Error::MoveNotFound) => Err(AppError::status(StatusCode::NOT_FOUND, e.to_string())),
        Err(Error::NotMovePlayer) => Err(AppError::status(StatusCode::FORBIDDEN, "Accès refusé")),
        Err(Error::Sqlx(e)) => Err(e.into()),
        Err(e) => {
            let body = page(&state, user, "", String::new(), None, None, Some(e.to_string())).await?;
            Ok((StatusCode::UNPROCESSABLE_ENTITY, body).into_response())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn date_dans_le_fuseau_de_l_organisation() {
        let tz = TimeZone::get("Europe/Paris").unwrap();
        let t: Timestamp = "2027-01-11T20:00:00Z".parse().unwrap();
        assert_eq!(format_date(t, &tz), "lun. 11/01 à 21:00");
    }
}
