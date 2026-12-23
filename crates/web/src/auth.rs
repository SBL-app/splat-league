//! Connexion Discord (OAuth2 + PKCE), session en cookie signé, contrôle des rôles.

use axum::extract::{Query, State};
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Redirect, Response};
use axum_extra::extract::CookieJar;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use cookie::time::Duration;
use cookie::{Cookie, SameSite};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use splat_db::Organization;
use splat_db::standings::{organization_by_guild_id, upsert_discord_user, user_by_id};
use uuid::Uuid;

use crate::roles::{Roles, roles_are_fresh, roles_from_member, safe_return_to};
use crate::session::{OAuthState, SessionData, sign, verify};
use crate::{AppError, AppState};

const AUTHORIZE_URL: &str = "https://discord.com/oauth2/authorize";
const SCOPES: &str = "identify guilds.members.read";
pub const SESSION_COOKIE: &str = "__session";
const OAUTH_COOKIE: &str = "__oauth";

#[derive(Debug, Clone)]
pub struct User {
    pub id: Uuid,
    pub discord_username: String,
    pub roles: Roles,
    pub roles_checked_at: i64,
}

fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

fn encode(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

fn login_path(return_to: &str, prompt_none: bool) -> String {
    format!("/auth/discord?{}returnTo={}", if prompt_none { "prompt=none&" } else { "" }, encode(return_to))
}

fn current_path(uri: &Uri) -> String {
    uri.path_and_query().map_or("/".into(), |p| p.to_string())
}

fn cookie(state: &AppState, name: &'static str, value: String, max_age: Duration) -> Cookie<'static> {
    Cookie::build((name, value))
        .http_only(true)
        .secure(state.config.production)
        .same_site(SameSite::Lax)
        .path("/")
        .max_age(max_age)
        .build()
}

/// L'organisation courante ; sinon erreur 500 explicite (pas de création automatique).
pub async fn current_organization(state: &AppState) -> Result<Organization, AppError> {
    organization_by_guild_id(&state.db, &state.config.discord_guild_id)
        .await?
        .ok_or_else(|| AppError::status(StatusCode::INTERNAL_SERVER_ERROR, "organisation introuvable pour DISCORD_GUILD_ID"))
}

pub async fn get_user(state: &AppState, jar: &CookieJar) -> Result<Option<User>, AppError> {
    let Some(session) = jar.get(SESSION_COOKIE).and_then(|c| verify::<SessionData>(&state.config.session_secrets, c.value()))
    else {
        return Ok(None);
    };
    let user = user_by_id(&state.db, session.user_id).await?;
    Ok(user.map(|u| User {
        id: u.id,
        discord_username: u.discord_username,
        roles: session.roles,
        roles_checked_at: session.roles_checked_at,
    }))
}

pub async fn require_user(state: &AppState, jar: &CookieJar, uri: &Uri) -> Result<User, AppError> {
    get_user(state, jar).await?.ok_or_else(|| AppError::Redirect(login_path(&current_path(uri), false)))
}

#[derive(Debug, Clone, Copy)]
pub enum Role {
    Staff,
    Admin,
}

pub async fn require_role(state: &AppState, jar: &CookieJar, uri: &Uri, role: Role) -> Result<User, AppError> {
    let user = require_user(state, jar, uri).await?;
    // Rôles trop anciens : on les relit sans interaction auprès de Discord.
    if !roles_are_fresh(user.roles_checked_at, now_ms()) {
        return Err(AppError::Redirect(login_path(&current_path(uri), true)));
    }
    let ok = match role {
        Role::Staff => user.roles.staff,
        Role::Admin => user.roles.admin,
    };
    if !ok {
        return Err(AppError::status(StatusCode::FORBIDDEN, "Accès refusé"));
    }
    Ok(user)
}

#[derive(Deserialize)]
pub struct StartQuery {
    #[serde(rename = "returnTo")]
    return_to: Option<String>,
    prompt: Option<String>,
}

/// GET /auth/discord
pub async fn start(State(state): State<AppState>, jar: CookieJar, Query(q): Query<StartQuery>) -> Response {
    let oauth = OAuthState {
        state: Uuid::new_v4().simple().to_string(),
        code_verifier: format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple()),
        return_to: safe_return_to(q.return_to.as_deref()).map(String::from),
        prompt_none: q.prompt.as_deref() == Some("none"),
    };
    let challenge = B64.encode(Sha256::digest(oauth.code_verifier.as_bytes()));
    let c = &state.config;
    let mut params = vec![
        ("response_type", "code"),
        ("client_id", &c.discord_client_id),
        ("redirect_uri", &c.discord_redirect_uri),
        ("state", &oauth.state),
        ("scope", SCOPES),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
    ];
    if oauth.prompt_none {
        params.push(("prompt", "none"));
    }
    let target = url::Url::parse_with_params(AUTHORIZE_URL, params).expect("URL valide");
    let jar = jar.add(cookie(&state, OAUTH_COOKIE, sign(&c.session_secrets, &oauth), Duration::seconds(600)));
    (jar, Redirect::to(target.as_str())).into_response()
}

#[derive(Deserialize)]
pub struct CallbackQuery {
    state: Option<String>,
    code: Option<String>,
    error: Option<String>,
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
}

#[derive(Deserialize)]
struct Me {
    id: String,
    username: String,
}

#[derive(Deserialize)]
struct Member {
    roles: Vec<String>,
}

fn bad_request(msg: &str) -> AppError {
    AppError::status(StatusCode::BAD_REQUEST, msg)
}

fn bad_gateway(msg: &str) -> impl Fn(reqwest::Error) -> AppError + '_ {
    move |e| {
        tracing::warn!("{msg} : {e}");
        AppError::status(StatusCode::BAD_GATEWAY, msg)
    }
}

/// GET /auth/discord/callback
pub async fn callback(
    State(state): State<AppState>,
    jar: CookieJar,
    Query(q): Query<CallbackQuery>,
) -> Result<Response, AppError> {
    let c = &state.config;
    let oauth = jar.get(OAUTH_COOKIE).and_then(|ck| verify::<OAuthState>(&c.session_secrets, ck.value()));
    let jar = jar.add(cookie(&state, OAUTH_COOKIE, String::new(), Duration::ZERO));
    let oauth = match (oauth, &q.state) {
        (Some(o), Some(s)) if *s == o.state => o,
        _ => return Err(bad_request("État OAuth invalide")),
    };

    if q.error.is_some() {
        // Relecture silencieuse refusée par Discord : on bascule sur le flux interactif.
        let target = match (&oauth.return_to, oauth.prompt_none) {
            (Some(r), true) => login_path(r, false),
            _ => "/".into(),
        };
        return Ok((jar, Redirect::to(&target)).into_response());
    }
    let code = q.code.ok_or_else(|| bad_request("Code OAuth manquant"))?;

    let form = [
        ("grant_type", "authorization_code"),
        ("code", &code),
        ("redirect_uri", &c.discord_redirect_uri),
        ("code_verifier", &oauth.code_verifier),
        ("client_id", &c.discord_client_id),
        ("client_secret", &c.discord_client_secret),
    ];
    let exchanged = state.http.post(format!("{}/oauth2/token", state.discord_api)).form(&form).send().await;
    let res = exchanged.map_err(bad_gateway("Discord injoignable pour l'échange du code"))?;
    let status = res.status();
    if !status.is_success() {
        // Corps d'erreur de Discord sans secret : `invalid_client` (identifiants faux), `invalid_grant` (code ou redirect URI).
        let reason = res.text().await.unwrap_or_default();
        tracing::warn!("échange du code Discord refusé : {status} {reason}");
        return Err(bad_request("Échange du code Discord refusé"));
    }
    let token =
        res.json::<TokenResponse>().await.map_err(bad_gateway("Réponse de Discord illisible à l'échange du code"))?.access_token;

    // Le jeton ne sert que pendant ce callback : il n'est ni stocké en base ni en session.
    let get = |path: String| state.http.get(format!("{}{path}", state.discord_api)).bearer_auth(&token).send();
    let me: Me = get("/users/@me".into())
        .await
        .and_then(|r| r.error_for_status())
        .map_err(bad_gateway("Lecture du profil Discord impossible"))?
        .json()
        .await
        .map_err(bad_gateway("Lecture du profil Discord impossible"))?;
    let member_res = get(format!("/users/@me/guilds/{}/member", c.discord_guild_id))
        .await
        .map_err(bad_gateway("Lecture du membre Discord impossible"))?;
    let member: Option<Member> = if member_res.status() == StatusCode::NOT_FOUND {
        None
    } else {
        let r = member_res.error_for_status().map_err(bad_gateway("Lecture du membre Discord impossible"))?;
        Some(r.json().await.map_err(bad_gateway("Lecture du membre Discord impossible"))?)
    };

    let org = current_organization(&state).await?;
    let user_id = upsert_discord_user(&state.db, &me.id, &me.username).await?;
    let session = SessionData {
        user_id,
        roles: roles_from_member(
            member.as_ref().map(|m| m.roles.as_slice()),
            org.admin_role_id.as_deref(),
            org.staff_role_id.as_deref(),
        ),
        roles_checked_at: now_ms(),
    };
    let jar = jar.add(cookie(&state, SESSION_COOKIE, sign(&c.session_secrets, &session), Duration::days(30)));
    Ok((jar, Redirect::to(oauth.return_to.as_deref().unwrap_or("/"))).into_response())
}

/// POST /auth/logout
/// Le cookie est toujours effacé, même absent de la requête.
pub async fn logout(State(state): State<AppState>, jar: CookieJar) -> Response {
    (jar.add(cookie(&state, SESSION_COOKIE, String::new(), Duration::ZERO)), Redirect::to("/")).into_response()
}
