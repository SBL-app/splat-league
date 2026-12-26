//! Équipes côté joueur : création, réinscription, roster, invitation par lien (SPEC §5).
//! Routes sous `/mon-equipe` et `/invitations` : les pages publiques `/equipes` sont à part.

use askama::Template;
use axum::Form;
use axum::extract::{OriginalUri, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum_extra::extract::CookieJar;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde::Deserialize;
use splat_core::roster::RosterPhase;
use splat_db::moves::{self, MoveInfo};
use splat_db::players::search_players;
use splat_db::standings::{list_seasons_with_divisions, user_by_id};
use splat_db::teams::{self, InviteInfo, SkipReason};
use splat_db::{Error, RosterMoveStatus, SeasonKind, SeasonStatus};
use uuid::Uuid;

use crate::admin::{fmt_date, parent};
use crate::auth::{User, current_organization, require_user};
use crate::challenges::{self, ChallengesSection};
use crate::me::format_date;
use crate::pages::{Viewer, viewer_of};
use crate::status::move_kind_label;
use crate::{AppError, AppState, render};

/// Erreur métier → message affichable à côté du formulaire ; pas capitaine/membre → 403 ; introuvable → 404.
fn svc<T>(r: splat_db::Result<T>) -> Result<Result<T, String>, AppError> {
    match r {
        Ok(v) => Ok(Ok(v)),
        Err(Error::Sqlx(e)) => Err(e.into()),
        Err(Error::NotCaptain | Error::NotAMember) => Err(AppError::status(StatusCode::FORBIDDEN, "Accès refusé")),
        Err(e @ (Error::TeamNotFound | Error::SeasonNotFound | Error::ChallengeNotFound)) => {
            Err(AppError::status(StatusCode::NOT_FOUND, e.to_string()))
        }
        Err(e) => Ok(Err(e.to_string())),
    }
}

pub(crate) fn uuid(raw: &str) -> Result<Uuid, AppError> {
    raw.parse().map_err(|_| AppError::status(StatusCode::NOT_FOUND, "Page introuvable"))
}

fn page(status: StatusCode, t: &impl Template) -> Response {
    (status, render(t)).into_response()
}

/// Lien vers `/moi` (déclaration du pseudo) qui revient ici ; `None` si le pseudo est déjà déclaré.
fn name_link(viewer: &Viewer, return_to: &str) -> Option<String> {
    viewer.needs_name.then(|| format!("/moi?returnTo={return_to}"))
}

struct SeasonOpt {
    id: Uuid,
    name: String,
    /// Fermeture automatique des inscriptions ; `None` : au démarrage de la saison.
    closes: Option<String>,
}

/// `registered` : saisons où l'équipe est déjà inscrite, à ne pas proposer. `only_tournaments` : elle est engagée dans une saison.
async fn open_seasons(state: &AppState, registered: &[Uuid], only_tournaments: bool) -> Result<Vec<SeasonOpt>, AppError> {
    let org = current_organization(state).await?;
    let mut open = vec![];
    for s in list_seasons_with_divisions(&state.db, org.id).await? {
        let excluded = only_tournaments && s.kind == SeasonKind::Season;
        if s.status != SeasonStatus::Registration || registered.contains(&s.id) || excluded {
            continue;
        }
        let closes_at = teams::registration_closes_at(&state.db, s.id).await?;
        if closes_at.is_none_or(|at| Timestamp::now() < at) {
            let closes = closes_at.map(|at| fmt_date(&splat_db::ts(at), &org.timezone));
            let name = if s.kind == SeasonKind::Tournament { format!("{} (tournoi)", s.name) } else { s.name };
            open.push(SeasonOpt { id: s.id, name, closes });
        }
    }
    Ok(open)
}

/// URL absolue, d'après l'origine de l'URL de rappel OAuth ; à défaut, lien relatif.
pub(crate) fn site_url(state: &AppState, path: &str) -> String {
    let origin = url::Url::parse(&state.config.discord_redirect_uri).map(|u| u.origin().ascii_serialization());
    format!("{}{path}", origin.unwrap_or_default())
}

async fn timezone(state: &AppState) -> Result<TimeZone, AppError> {
    Ok(TimeZone::get(&current_organization(state).await?.timezone).unwrap_or(TimeZone::UTC))
}

pub(crate) fn manage_path(season_team_id: Uuid) -> String {
    format!("/mon-equipe/inscription/{season_team_id}")
}

// ---------- création ----------

#[derive(Template)]
#[template(path = "team/new.html")]
struct NewTeam {
    user: Option<Viewer>,
    seasons: Vec<SeasonOpt>,
    season_value: String,
    name_value: String,
    name_link: Option<String>,
    error: Option<String>,
}

async fn new_page(
    state: &AppState,
    user: User,
    season_value: String,
    name_value: String,
    error: Option<String>,
    status: StatusCode,
) -> Result<Response, AppError> {
    let viewer = viewer_of(state, user).await?;
    let name_link = name_link(&viewer, "/mon-equipe/nouvelle");
    let seasons = open_seasons(state, &[], false).await?;
    Ok(page(status, &NewTeam { user: Some(viewer), seasons, season_value, name_value, name_link, error }))
}

/// GET /mon-equipe/nouvelle
pub async fn new_show(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
) -> Result<Response, AppError> {
    let user = require_user(&state, &jar, &uri).await?;
    new_page(&state, user, String::new(), String::new(), None, StatusCode::OK).await
}

#[derive(Deserialize)]
pub struct NewForm {
    season_id: Uuid,
    name: String,
    /// Jeton d'un lien d'inscription exceptionnel.
    link: Option<String>,
}

/// POST /mon-equipe/nouvelle
pub async fn new_post(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Form(f): Form<NewForm>,
) -> Result<Response, AppError> {
    let user = require_user(&state, &jar, &uri).await?;
    let link = f.link.as_deref();
    match svc(teams::create_team_for_season(&state.db, f.season_id, &f.name, user.id, link, Timestamp::now()).await)? {
        Ok(t) => Ok(Redirect::to(&manage_path(t.season_team_id)).into_response()),
        Err(msg) if f.link.is_some() => link_page(&state, user, f.link.unwrap_or_default(), f.name, Some(msg)).await,
        Err(msg) => new_page(&state, user, f.season_id.to_string(), f.name, Some(msg), StatusCode::UNPROCESSABLE_ENTITY).await,
    }
}

// ---------- réinscription ----------

#[derive(Template)]
#[template(path = "team/reregister.html")]
struct Reregister {
    user: Option<Viewer>,
    team_id: Uuid,
    team_name: String,
    seasons: Vec<SeasonOpt>,
    season_value: String,
    copy_previous: bool,
    name_link: Option<String>,
    error: Option<String>,
}

struct Skipped {
    name: String,
    reason: &'static str,
}

#[derive(Template)]
#[template(path = "team/reregistered.html")]
struct Reregistered {
    user: Option<Viewer>,
    season_team_id: Uuid,
    skipped: Vec<Skipped>,
}

#[allow(clippy::too_many_arguments)]
async fn reregister_page(
    state: &AppState,
    user: User,
    team_id: Uuid,
    season_value: String,
    copy_previous: bool,
    error: Option<String>,
    status: StatusCode,
) -> Result<Response, AppError> {
    let org = current_organization(state).await?;
    let (current, reregistrable) = teams::my_teams(&state.db, user.id, org.id).await?;
    let team_name = match reregistrable.iter().find(|r| r.team_id == team_id) {
        Some(r) => r.team_name.clone(),
        // Déjà inscrite à une saison ouverte : on renvoie vers sa gestion ; sinon, pas capitaine de sa dernière saison.
        None => match current.iter().find(|c| c.team_id == team_id) {
            Some(c) if status == StatusCode::OK => return Ok(Redirect::to(&manage_path(c.season_team_id)).into_response()),
            Some(c) => c.team_name.clone(),
            None if error.is_some() => "Mon équipe".into(),
            None => return Err(AppError::status(StatusCode::FORBIDDEN, "Accès refusé")),
        },
    };
    let viewer = viewer_of(state, user).await?;
    let name_link = name_link(&viewer, &format!("/mon-equipe/reinscription/{team_id}"));
    // Après un refus, la saison choisie reste proposée à côté du motif.
    let registered: Vec<Uuid> = current.iter().filter(|c| c.team_id == team_id && error.is_none()).map(|c| c.season_id).collect();
    let in_season = current.iter().any(|c| c.team_id == team_id && c.season_kind == SeasonKind::Season);
    let seasons = open_seasons(state, &registered, in_season).await?;
    Ok(page(
        status,
        &Reregister { user: Some(viewer), team_id, team_name, seasons, season_value, copy_previous, name_link, error },
    ))
}

/// GET /mon-equipe/reinscription/{team_id}
pub async fn reregister_show(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(team_id): Path<String>,
) -> Result<Response, AppError> {
    let user = require_user(&state, &jar, &uri).await?;
    reregister_page(&state, user, uuid(&team_id)?, String::new(), true, None, StatusCode::OK).await
}

#[derive(Deserialize)]
pub struct ReregisterForm {
    season_id: Uuid,
    /// Case à cocher : présente (« on ») seulement si cochée.
    copy_previous: Option<String>,
    /// Jeton d'un lien d'inscription exceptionnel.
    link: Option<String>,
}

fn skip_reason(r: SkipReason) -> &'static str {
    match r {
        SkipReason::NoInGameName => "pas de pseudo en jeu déclaré",
        SkipReason::AlreadyInTeam => "déjà dans une autre équipe cette saison",
        SkipReason::RosterFull => "roster complet",
    }
}

/// POST /mon-equipe/reinscription/{team_id}
pub async fn reregister_post(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(team_id): Path<String>,
    Form(f): Form<ReregisterForm>,
) -> Result<Response, AppError> {
    let user = require_user(&state, &jar, &parent(&uri, 3)).await?;
    let team_id = uuid(&team_id)?;
    let copy = f.copy_previous.is_some();
    let res =
        teams::register_team_for_season(&state.db, team_id, f.season_id, user.id, copy, f.link.as_deref(), Timestamp::now())
            .await;
    match svc(res)? {
        Ok(reg) if reg.skipped.is_empty() => Ok(Redirect::to(&manage_path(reg.season_team_id)).into_response()),
        Ok(reg) => {
            let mut skipped = vec![];
            for (id, reason) in reg.skipped {
                let name = user_by_id(&state.db, id).await?.map_or_else(|| "Joueur inconnu".into(), |u| u.discord_username);
                skipped.push(Skipped { name, reason: skip_reason(reason) });
            }
            Ok(page(
                StatusCode::OK,
                &Reregistered { user: Some(viewer_of(&state, user).await?), season_team_id: reg.season_team_id, skipped },
            ))
        }
        Err(msg) if f.link.is_some() => link_page(&state, user, f.link.unwrap_or_default(), String::new(), Some(msg)).await,
        Err(msg) => {
            reregister_page(&state, user, team_id, f.season_id.to_string(), copy, Some(msg), StatusCode::UNPROCESSABLE_ENTITY)
                .await
        }
    }
}

// ---------- inscription exceptionnelle ----------

#[derive(Template)]
#[template(path = "team/link.html")]
struct LinkPage {
    user: Option<Viewer>,
    token: String,
    season_id: Uuid,
    season_name: String,
    /// Équipes que le joueur peut réinscrire.
    teams: Vec<teams::ReregistrableTeam>,
    name_value: String,
    name_link: Option<String>,
    error: Option<String>,
}

/// Formulaires d'inscription d'une nouvelle équipe et de réinscription, qui portent le jeton du lien.
async fn link_page(
    state: &AppState,
    user: User,
    token: String,
    name_value: String,
    error: Option<String>,
) -> Result<Response, AppError> {
    let Some((season_id, season_name)) = teams::registration_link_season(&state.db, &token, Timestamp::now()).await? else {
        let msg = "Ce lien d'inscription n'est pas ou plus valable : demande un nouveau lien à un admin.";
        return Err(AppError::status(StatusCode::NOT_FOUND, msg));
    };
    let org = current_organization(state).await?;
    let teams = teams::my_teams(&state.db, user.id, org.id).await?.1;
    let viewer = viewer_of(state, user).await?;
    let name_link = name_link(&viewer, &format!("/inscriptions/{token}"));
    let status = if error.is_some() { StatusCode::UNPROCESSABLE_ENTITY } else { StatusCode::OK };
    Ok(page(status, &LinkPage { user: Some(viewer), token, season_id, season_name, teams, name_value, name_link, error }))
}

/// GET /inscriptions/{token} : lien exceptionnel créé par un admin après la fermeture des inscriptions.
pub async fn link_show(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(token): Path<String>,
) -> Result<Response, AppError> {
    let user = require_user(&state, &jar, &uri).await?;
    link_page(&state, user, token, String::new(), None).await
}

// ---------- gestion du roster ----------

struct MemberRow {
    user_id: Uuid,
    name: String,
    discord: String,
    is_captain: bool,
    is_me: bool,
    joined: String,
}

struct InviteView {
    url: String,
    expires: String,
}

/// Ligne d'un mouvement : gestion d'équipe, `/moi` et file staff.
pub(crate) struct MoveRow {
    pub id: Uuid,
    pub player: String,
    pub kind: &'static str,
    pub from: String,
    pub to: String,
    pub status: RosterMoveStatus,
    pub when: String,
}

pub(crate) fn move_row(m: MoveInfo, tz: &TimeZone) -> MoveRow {
    let team = |t: Option<String>, d: Option<String>| match (t, d) {
        (Some(t), Some(d)) => format!("{t} ({d})"),
        (Some(t), None) => t,
        _ => "–".into(),
    };
    MoveRow {
        id: m.id,
        player: m.discord_username,
        kind: move_kind_label(m.kind),
        from: team(m.from_team, m.from_division),
        to: team(m.to_team, m.to_division),
        status: m.status,
        when: format_date(m.created_at.to_jiff(), tz),
    }
}

struct HitRow {
    user_id: Uuid,
    label: String,
}

/// Section « Mouvements » (phase `in_season`) : quotas restants, historique, recherche du capitaine.
struct MovesView {
    adds_left: i64,
    transfers_left: i64,
    rows: Vec<MoveRow>,
    search: String,
    hits: Vec<HitRow>,
}

#[derive(Template)]
#[template(path = "team/manage.html")]
struct Manage {
    user: Option<Viewer>,
    season_team_id: Uuid,
    team_name: String,
    season_name: String,
    season_status: SeasonStatus,
    division: Option<String>,
    rows: Vec<MemberRow>,
    is_captain: bool,
    /// Avant la semaine 1 : invitations, départs et retraits possibles.
    roster_open: bool,
    in_season: bool,
    error: Option<String>,
    invite: Option<InviteView>,
    moves: Option<MovesView>,
    /// Matchs libres, pendant la pré-saison.
    challenges: Option<ChallengesSection>,
}

/// Page de gestion : lecture pour les membres (403 sinon), actions affichées aux capitaines.
async fn manage_page(
    state: &AppState,
    user: User,
    season_team_id: Uuid,
    status: StatusCode,
    error: Option<String>,
    invite: Option<InviteView>,
    search: &str,
) -> Result<Response, AppError> {
    let now = Timestamp::now();
    let roster = match svc(teams::team_roster(&state.db, season_team_id).await)? {
        Ok(r) => r,
        Err(msg) => return Err(AppError::status(StatusCode::NOT_FOUND, msg)),
    };
    let Some(me) = roster.members.iter().find(|m| m.user_id == user.id) else {
        return Err(AppError::status(StatusCode::FORBIDDEN, "Accès refusé"));
    };
    let is_captain = me.is_captain;
    let phase = teams::season_roster_phase_db(&state.db, roster.season.id, now).await?;
    let tz = timezone(state).await?;
    let rows = roster
        .members
        .iter()
        .map(|m| MemberRow {
            user_id: m.user_id,
            name: m.in_game_name.clone().unwrap_or_else(|| m.discord_username.clone()),
            discord: m.discord_username.clone(),
            is_captain: m.is_captain,
            is_me: m.user_id == user.id,
            joined: format_date(m.joined_at.to_jiff(), &tz),
        })
        .collect();
    let in_season = phase == Some(RosterPhase::InSeason);
    let moves = if in_season {
        let m = moves::moves_for_team(&state.db, season_team_id).await?;
        let search = search.trim().to_string();
        let hits = if is_captain { search_players(&state.db, &search, now, 10).await? } else { vec![] };
        Some(MovesView {
            adds_left: m.adds_left,
            transfers_left: m.transfers_left,
            rows: m.moves.into_iter().rev().map(|m| move_row(m, &tz)).collect(),
            hits: hits
                .into_iter()
                .map(|h| HitRow {
                    user_id: h.user_id,
                    label: match h.in_game_name {
                        Some(n) => format!("{n} ({})", h.discord_username),
                        None => format!("{} (pas de pseudo en jeu)", h.discord_username),
                    },
                })
                .collect(),
            search,
        })
    } else {
        None
    };
    Ok(page(
        status,
        &Manage {
            user: Some(viewer_of(state, user).await?),
            season_team_id,
            team_name: roster.team_name,
            season_name: roster.season.name,
            season_status: roster.season.status,
            division: roster.division.map(|d| d.name),
            rows,
            is_captain,
            roster_open: matches!(phase, Some(RosterPhase::Building | RosterPhase::Locked)),
            in_season,
            error,
            invite,
            moves,
            challenges: challenges::section(state, season_team_id, now, &tz).await?,
        },
    ))
}

#[derive(Deserialize)]
pub struct SearchQuery {
    /// Recherche d'un joueur à ajouter (nom Discord ou pseudo en jeu).
    #[serde(default)]
    q: String,
}

/// GET /mon-equipe/inscription/{id}
pub async fn manage(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<String>,
    Query(q): Query<SearchQuery>,
) -> Result<Response, AppError> {
    let user = require_user(&state, &jar, &uri).await?;
    manage_page(&state, user, uuid(&id)?, StatusCode::OK, None, None, &q.q).await
}

/// Exécute une action de roster : succès → retour à la page de gestion, erreur métier → 422 avec message.
pub(crate) async fn act(
    state: &AppState,
    user: User,
    id: Uuid,
    res: splat_db::Result<()>,
    done: Option<String>,
) -> Result<Response, AppError> {
    match svc(res)? {
        Ok(()) => Ok(Redirect::to(&done.unwrap_or_else(|| manage_path(id))).into_response()),
        Err(msg) => manage_page(state, user, id, StatusCode::UNPROCESSABLE_ENTITY, Some(msg), None, "").await,
    }
}

/// POST /mon-equipe/inscription/{id}/invitation : le lien s'affiche dans la réponse (pas dans une URL).
pub async fn invite_create(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<String>,
) -> Result<Response, AppError> {
    let user = require_user(&state, &jar, &parent(&uri, 3)).await?;
    let id = uuid(&id)?;
    match svc(teams::create_invite(&state.db, id, user.id, Timestamp::now()).await)? {
        Ok((token, expires_at)) => {
            let url = site_url(&state, &format!("/invitations/{token}"));
            let expires = format_date(expires_at, &timezone(&state).await?);
            manage_page(&state, user, id, StatusCode::OK, None, Some(InviteView { url, expires }), "").await
        }
        Err(msg) => manage_page(&state, user, id, StatusCode::UNPROCESSABLE_ENTITY, Some(msg), None, "").await,
    }
}

#[derive(Deserialize)]
pub struct CaptainForm {
    user_id: Uuid,
    captain: bool,
}

/// POST /mon-equipe/inscription/{id}/capitaine
pub async fn captain_post(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<String>,
    Form(f): Form<CaptainForm>,
) -> Result<Response, AppError> {
    let user = require_user(&state, &jar, &parent(&uri, 3)).await?;
    let id = uuid(&id)?;
    let res = teams::set_captain(&state.db, id, f.user_id, f.captain, user.id).await;
    act(&state, user, id, res, None).await
}

#[derive(Deserialize)]
pub struct MemberForm {
    user_id: Uuid,
}

/// POST /mon-equipe/inscription/{id}/retirer
pub async fn remove_post(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<String>,
    Form(f): Form<MemberForm>,
) -> Result<Response, AppError> {
    let user = require_user(&state, &jar, &parent(&uri, 3)).await?;
    let id = uuid(&id)?;
    let res = teams::remove_member(&state.db, id, f.user_id, user.id, Timestamp::now()).await;
    act(&state, user, id, res, None).await
}

/// POST /mon-equipe/inscription/{id}/quitter
pub async fn leave_post(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<String>,
) -> Result<Response, AppError> {
    let user = require_user(&state, &jar, &parent(&uri, 3)).await?;
    let id = uuid(&id)?;
    let res = teams::leave_team(&state.db, id, user.id, Timestamp::now()).await;
    act(&state, user, id, res, Some("/moi".into())).await
}

/// POST /mon-equipe/inscription/{id}/mouvements/ajout : demande d'ajout ou de transfert (capitaine).
pub async fn move_join_post(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<String>,
    Form(f): Form<MemberForm>,
) -> Result<Response, AppError> {
    let user = require_user(&state, &jar, &parent(&uri, 3)).await?;
    let id = uuid(&id)?;
    let res = moves::request_join(&state.db, id, f.user_id, user.id, Timestamp::now()).await.map(drop);
    act(&state, user, id, res, None).await
}

/// POST /mon-equipe/inscription/{id}/mouvements/depart : départ demandé par le joueur ou un capitaine.
pub async fn move_leave_post(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<String>,
    Form(f): Form<MemberForm>,
) -> Result<Response, AppError> {
    let user = require_user(&state, &jar, &parent(&uri, 3)).await?;
    let id = uuid(&id)?;
    let res = moves::request_leave(&state.db, id, f.user_id, user.id, Timestamp::now()).await.map(drop);
    act(&state, user, id, res, None).await
}

// ---------- invitation ----------

#[derive(Template)]
#[template(path = "team/invite.html")]
struct Invite {
    user: Option<Viewer>,
    token: String,
    info: Option<InviteInfo>,
    can_join: bool,
    name_link: Option<String>,
    error: Option<String>,
}

async fn invite_page(
    state: &AppState,
    user: User,
    token: String,
    error: Option<String>,
    status: StatusCode,
) -> Result<Response, AppError> {
    let viewer = viewer_of(state, user).await?;
    let info = teams::invite_info(&state.db, &token, Timestamp::now()).await?;
    let (status, error, can_join) = match &info {
        None => (StatusCode::NOT_FOUND, Some("Cette invitation n'existe pas.".to_string()), false),
        Some(i) if i.expired => {
            (StatusCode::GONE, Some("Cette invitation a expiré : demande un nouveau lien à ton capitaine.".into()), false)
        }
        Some(_) => (status, error, true),
    };
    let name_link = name_link(&viewer, &format!("/invitations/{token}"));
    Ok(page(status, &Invite { user: Some(viewer), token, info, can_join, name_link, error }))
}

/// GET /invitations/{token} : sans session, connexion puis retour ici.
pub async fn invite_show(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(token): Path<String>,
) -> Result<Response, AppError> {
    let user = require_user(&state, &jar, &uri).await?;
    invite_page(&state, user, token, None, StatusCode::OK).await
}

/// POST /invitations/{token}
pub async fn invite_accept(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(token): Path<String>,
) -> Result<Response, AppError> {
    let user = require_user(&state, &jar, &uri).await?;
    match svc(teams::accept_invite(&state.db, &token, user.id, Timestamp::now()).await)? {
        Ok(()) => Ok(Redirect::to("/moi").into_response()),
        Err(msg) => invite_page(&state, user, token, Some(msg), StatusCode::UNPROCESSABLE_ENTITY).await,
    }
}
