//! Section « Report » de la page de match (SPEC §8) : demande d'un capitaine, accord ou refus de l'adversaire.
//! La validation staff se fait dans la file `/admin/a-traiter` (`admin_queue`).

use axum::extract::{OriginalUri, Path, State};
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Redirect, Response};
use axum_extra::extract::CookieJar;
use jiff::Timestamp;
use splat_core::Side;
use splat_core::postpone::POSTPONE_QUOTA;
use splat_db::postponements::{postponements_of_match, request_postponement, respond_to_postponement, team_postpone_ctx};
use splat_db::public::MatchPage;
use splat_db::teams::captain_side;
use splat_db::{Error, MatchKind, MatchStatus, PostponementStatus, SeasonKind, WeekKind};
use uuid::Uuid;

use crate::auth::{User, require_user};
use crate::public::match_page_html;
use crate::{AppError, AppState};

pub struct PostponeLine {
    pub(crate) id: Uuid,
    pub(crate) team: String,
    pub(crate) status: &'static str,
    pub(crate) automatic: bool,
    pub(crate) can_respond: bool,
}

/// Données du gabarit `match/postpone.html`, inclus par la page du match.
pub struct PostponeSection {
    pub(crate) match_id: Uuid,
    pub(crate) lines: Vec<PostponeLine>,
    /// Reports utilisés (en attente compris) par équipe, sur `quota`.
    pub(crate) quotas: Vec<(String, i32)>,
    pub(crate) quota: i32,
    /// Report demandé ou validé : pastille « reporté ».
    pub(crate) flagged: bool,
    pub(crate) can_request: bool,
    pub(crate) error: String,
}

fn status_label(s: PostponementStatus) -> &'static str {
    match s {
        PostponementStatus::PendingTeam => "en attente de l'équipe adverse",
        PostponementStatus::PendingStaff => "en attente du staff",
        PostponementStatus::Approved => "validé",
        PostponementStatus::Rejected => "refusé",
    }
}

async fn side_of(state: &AppState, user: &User, m: &MatchPage) -> Result<Option<Side>, AppError> {
    let mut conn = state.db.acquire().await?;
    Ok(captain_side(&mut conn, user.id, m.team_a.season_team_id, m.team_b.season_team_id).await?)
}

/// `None` hors capitaines des deux équipes et staff (dont les visiteurs non connectés), et en pré-saison (aucun report
/// possible, SPEC §16) sauf pour afficher un refus.
pub async fn section(
    state: &AppState,
    user: Option<&User>,
    m: &MatchPage,
    error: Option<String>,
) -> Result<Option<PostponeSection>, AppError> {
    let Some(user) = user else { return Ok(None) };
    // Ni en pré-saison, ni dans un tournoi.
    if (m.kind == MatchKind::Preseason || m.season.kind == SeasonKind::Tournament) && error.is_none() {
        return Ok(None);
    }
    let side = side_of(state, user, m).await?;
    if side.is_none() && !user.roles.staff {
        return Ok(None);
    }
    let mine = side.map(|s| if s == Side::A { m.team_a.season_team_id } else { m.team_b.season_team_id });
    let ps = postponements_of_match(&state.db, m.id).await?;
    let flagged = m.postponed || ps.iter().any(|p| p.status != PostponementStatus::Rejected);
    let lines = ps
        .into_iter()
        .map(|p| PostponeLine {
            id: p.id,
            can_respond: p.status == PostponementStatus::PendingTeam && mine.is_some_and(|t| t != p.season_team_id),
            team: p.team_name,
            status: status_label(p.status),
            automatic: p.automatic,
        })
        .collect();
    let mut quotas = vec![];
    for t in [&m.team_a, &m.team_b] {
        quotas.push((t.name.clone(), team_postpone_ctx(&state.db, t.season_team_id).await?.used));
    }
    Ok(Some(PostponeSection {
        match_id: m.id,
        lines,
        quotas,
        quota: POSTPONE_QUOTA,
        flagged,
        can_request: side.is_some()
            && matches!(m.status, MatchStatus::Unscheduled | MatchStatus::Scheduled)
            && m.week.kind != WeekKind::Catchup
            && m.kind != MatchKind::Preseason,
        error: error.unwrap_or_default(),
    }))
}

fn parse_id(id: &str, what: &str) -> Result<Uuid, AppError> {
    id.parse().map_err(|_| AppError::status(StatusCode::NOT_FOUND, format!("{what} introuvable")))
}

/// `PostponeQuota` regroupe trois refus du cœur : on précise lequel au capitaine.
async fn quota_message(state: &AppState, user: &User, match_id: Uuid) -> Result<String, AppError> {
    let Some(m) = splat_db::public::match_page(&state.db, match_id).await? else {
        return Ok(Error::PostponeQuota.to_string());
    };
    if matches!(m.kind, MatchKind::Playoff | MatchKind::Preseason) {
        return Ok("Aucun report possible en playoffs, en tournoi ni en pré-saison.".into());
    }
    let team = if side_of(state, user, &m).await? == Some(Side::B) { m.team_b.season_team_id } else { m.team_a.season_team_id };
    Ok(if team_postpone_ctx(&state.db, team).await?.pending > 0 {
        "Un report est déjà en attente pour ton équipe.".into()
    } else {
        format!("Quota atteint : {POSTPONE_QUOTA} reports par saison.")
    })
}

/// Succès : retour à la page du match. Pas capitaine : 403. Autre refus métier : 422, message dans la section.
async fn finish(
    state: &AppState,
    jar: &CookieJar,
    user: &User,
    match_id: Uuid,
    r: Result<(), Error>,
) -> Result<Response, AppError> {
    let message = match r {
        Ok(()) => return Ok(Redirect::to(&format!("/matchs/{match_id}")).into_response()),
        Err(e @ Error::NotCaptain) => return Err(AppError::status(StatusCode::FORBIDDEN, e.to_string())),
        Err(Error::MatchNotFound) => return Err(AppError::status(StatusCode::NOT_FOUND, "Match introuvable")),
        Err(Error::PostponementNotFound) => return Err(AppError::status(StatusCode::NOT_FOUND, "Report introuvable")),
        Err(Error::PostponeQuota) => quota_message(state, user, match_id).await?,
        Err(Error::AlreadyInCatchup) => "Le match est déjà en semaine de rattrapage.".into(),
        Err(Error::MatchNotPostponable) => "Seul un match non planifié ou planifié peut être reporté.".into(),
        Err(Error::PostponementWrongState) => "Ce report a déjà reçu une réponse.".into(),
        Err(e) => return Err(e.into()),
    };
    let page = match_page_html(state, jar, &match_id.to_string(), None, Some(message), None).await?;
    Ok((StatusCode::UNPROCESSABLE_ENTITY, page).into_response())
}

/// POST /matchs/{id}/reports
pub async fn request(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<String>,
) -> Result<Response, AppError> {
    let user = require_user(&state, &jar, &uri).await?;
    let id = parse_id(&id, "Match")?;
    let r = request_postponement(&state.db, id, user.id, Timestamp::now()).await.map(drop);
    finish(&state, &jar, &user, id, r).await
}

async fn respond(
    state: AppState,
    jar: CookieJar,
    uri: Uri,
    (id, pid): (String, String),
    accept: bool,
) -> Result<Response, AppError> {
    let user = require_user(&state, &jar, &uri).await?;
    let (id, pid) = (parse_id(&id, "Match")?, parse_id(&pid, "Report")?);
    // Le report doit appartenir au match de l'URL (on y redirige ensuite).
    if !postponements_of_match(&state.db, id).await?.iter().any(|p| p.id == pid) {
        return Err(AppError::status(StatusCode::NOT_FOUND, "Report introuvable"));
    }
    let r = respond_to_postponement(&state.db, pid, user.id, accept).await;
    finish(&state, &jar, &user, id, r).await
}

/// POST /matchs/{id}/reports/{postponement_id}/accepter
pub async fn accept(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(ids): Path<(String, String)>,
) -> Result<Response, AppError> {
    respond(state, jar, uri, ids, true).await
}

/// POST /matchs/{id}/reports/{postponement_id}/refuser
pub async fn refuse(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(ids): Path<(String, String)>,
) -> Result<Response, AppError> {
    respond(state, jar, uri, ids, false).await
}
