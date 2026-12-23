//! `/admin/saisons/{id}/pre-saison` (#225) : semaines de pré-saison, brouillon, échanges, cartes et publication.
//! Rôle admin partout : intentions, repos et avertissements d'un brouillon ne sont jamais publics.

use askama::Template;
use axum::Form;
use axum::extract::{OriginalUri, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum_extra::extract::CookieJar;
use serde::Deserialize;
use splat_db::admin::SeasonOverview;
use splat_db::preseason::{self, PreseasonConfig};
use splat_db::preseason_weeks::{PreseasonWeekState, PreseasonWeekView, ProposedMatchView, preseason_weeks};
use splat_db::{DivisionKind, MatchIntent, MatchStatus};
use uuid::Uuid;

use crate::admin::{CopyQuery, fmt_date, overview, page, parent, svc, week_get, week_post};
use crate::auth::{Role, current_organization, require_role};
use crate::pages::{Viewer, viewer_of};
use crate::{AppError, AppState};

struct WeekCard {
    w: PreseasonWeekView,
    starts: String,
    ends: String,
}

impl WeekCard {
    /// (libellé, variante du badge).
    fn badge(&self) -> (&'static str, &'static str) {
        match (self.w.state, self.w.over) {
            (PreseasonWeekState::Published, _) => ("Publiée", "success"),
            (_, true) => ("Terminée, jamais publiée", "neutral"),
            (PreseasonWeekState::Draft, _) => ("Brouillon", "warning"),
            (PreseasonWeekState::Upcoming, _) => ("À venir", "neutral"),
        }
    }
    fn draft(&self) -> bool {
        self.w.state == PreseasonWeekState::Draft
    }
    fn published(&self) -> bool {
        self.w.state == PreseasonWeekState::Published
    }
    fn intent(&self, m: &ProposedMatchView) -> &'static str {
        match m.intent {
            MatchIntent::ConfirmLevel => "Confirmer le niveau",
            MatchIntent::TestLimit => "Tester la limite",
        }
    }
    fn status(&self, m: &ProposedMatchView) -> &'static str {
        match m.status {
            MatchStatus::Unscheduled => "À planifier",
            MatchStatus::Scheduled => "Planifié",
            MatchStatus::NotPlayed => "Non joué",
            MatchStatus::Validated | MatchStatus::Forfeit => "Terminé",
            _ => "En cours",
        }
    }
}

#[derive(Template)]
#[template(path = "admin/preseason_weeks.html")]
struct WeeksPage {
    user: Option<Viewer>,
    overview: SeasonOverview,
    enabled: bool,
    weeks: Vec<WeekCard>,
    /// Aucune semaine publiée : la prochaine publication fige le premier seeding.
    first_publication: bool,
    /// Message de réussite.
    done: Option<String>,
    /// Refus d'une action, et sa semaine (0 : toute la page).
    error: Option<(i32, String)>,
}

#[derive(Deserialize, Default)]
pub struct DoneQuery {
    saved: Option<i32>,
    publiee: Option<i32>,
    echange: Option<i32>,
}

async fn render_page(
    state: &AppState,
    user: Viewer,
    season_id: &str,
    q: DoneQuery,
    error: Option<(i32, String)>,
) -> Result<Response, AppError> {
    let overview = overview(state, season_id).await?;
    let tz = current_organization(state).await?.timezone;
    let sid = overview.season.id;
    let enabled = preseason::preseason_config(&state.db, sid).await?.is_some();
    let weeks: Vec<WeekCard> = preseason_weeks(&state.db, sid, jiff::Timestamp::now())
        .await?
        .into_iter()
        .map(|w| WeekCard { starts: fmt_date(&w.starts_at, &tz), ends: fmt_date(&w.ends_at, &tz), w })
        .collect();
    let first_publication = !weeks.iter().any(WeekCard::published);
    let published = |n: i32| weeks.iter().any(|c| c.w.index == n && c.published());
    let done = match q {
        DoneQuery { saved: Some(n), .. } => Some(format!("Cartes de la semaine {n} enregistrées.")),
        DoneQuery { publiee: Some(n), .. } => {
            Some(format!("Semaine {n} publiée : le bot ouvre les fils Discord et annonce les matchs dans la minute."))
        }
        DoneQuery { echange: Some(n), .. } if published(n) => Some(format!(
            "Adversaires échangés en semaine {n} : le bot retire les joueurs des anciens fils et annonce les nouveaux matchs."
        )),
        DoneQuery { echange: Some(n), .. } => Some(format!("Adversaires échangés en semaine {n}.")),
        _ => None,
    };
    let status = if error.is_some() { StatusCode::BAD_REQUEST } else { StatusCode::OK };
    Ok(page(status, &WeeksPage { user: Some(user), overview, enabled, weeks, first_publication, done, error }))
}

pub async fn show(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<String>,
    Query(q): Query<DoneQuery>,
) -> Result<Response, AppError> {
    let user = require_role(&state, &jar, &uri, Role::Admin).await?;
    render_page(&state, viewer_of(&state, user).await?, &id, q, None).await
}

/// Durée réduite : les semaines `weeks` perdraient leur brouillon. Renvoie la même configuration, une fois confirmée.
#[derive(Template)]
#[template(path = "admin/preseason_confirm.html")]
struct ConfirmPage {
    user: Option<Viewer>,
    overview: SeasonOverview,
    weeks: String,
    config: PreseasonConfig,
}

pub(crate) async fn confirm_removal(
    state: &AppState,
    user: Viewer,
    season_id: &str,
    weeks: String,
    config: PreseasonConfig,
) -> Result<Response, AppError> {
    let overview = overview(state, season_id).await?;
    Ok(page(StatusCode::CONFLICT, &ConfirmPage { user: Some(user), overview, weeks, config }))
}

/// POST /admin/saisons/{id}/pre-saison/semaines : crée les semaines (sinon le bot le fait le premier lundi), pour en
/// définir les cartes à l'avance.
pub async fn create(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<String>,
) -> Result<Response, AppError> {
    let user = require_role(&state, &jar, &parent(&uri, 4), Role::Admin).await?;
    let sid = overview(&state, &id).await?.season.id;
    match svc(preseason::create_preseason(&state.db, sid).await)? {
        Ok(_) => Ok(Redirect::to(&format!("/admin/saisons/{id}/pre-saison")).into_response()),
        Err(e) => render_page(&state, viewer_of(&state, user).await?, &id, DoneQuery::default(), Some((0, e))).await,
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct ActionForm {
    team_a: String,
    team_b: String,
}

/// POST /admin/saisons/{id}/pre-saison/semaines/{semaine}/{action} : generer (ou refaire) le brouillon, echanger deux
/// équipes, publier.
pub async fn action(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path((id, index, action)): Path<(String, String, String)>,
    Form(f): Form<ActionForm>,
) -> Result<Response, AppError> {
    let user = require_role(&state, &jar, &parent(&uri, 4), Role::Admin).await?;
    let sid = overview(&state, &id).await?.season.id;
    let index: i32 = index.parse().map_err(|_| AppError::status(StatusCode::NOT_FOUND, "semaine introuvable"))?;
    let (db, now) = (&state.db, jiff::Timestamp::now());
    let (done, result) = match action.as_str() {
        "generer" => ("", svc(preseason::generate_week_draft(db, sid, index, now).await)?.map(drop)),
        "publier" => ("publiee", svc(preseason::publish_week(db, sid, index, now).await)?.map(drop)),
        "echanger" => match (f.team_a.parse::<Uuid>(), f.team_b.parse::<Uuid>()) {
            (Ok(a), Ok(b)) => ("echange", svc(preseason::swap_teams(db, sid, index, a, b, now).await)?),
            _ => ("", Err("Choisissez les deux équipes à échanger.".into())),
        },
        _ => return Err(AppError::status(StatusCode::NOT_FOUND, "Page introuvable")),
    };
    match result {
        Ok(()) => {
            let query = if done.is_empty() { String::new() } else { format!("?{done}={index}") };
            Ok(Redirect::to(&format!("/admin/saisons/{id}/pre-saison{query}#semaine-{index}")).into_response())
        }
        Err(e) => render_page(&state, viewer_of(&state, user).await?, &id, DoneQuery::default(), Some((index, e))).await,
    }
}

/// Cartes imposées d'une semaine : l'écran des semaines de saison régulière.
pub async fn maps(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(path): Path<(String, String)>,
    Query(q): Query<CopyQuery>,
) -> Result<Response, AppError> {
    week_get(&state, &jar, &uri, path, DivisionKind::Preseason, q.copier.is_some()).await
}

pub async fn maps_post(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(path): Path<(String, String)>,
    Form(fields): Form<Vec<(String, String)>>,
) -> Result<Response, AppError> {
    week_post(&state, &jar, &uri, path, DivisionKind::Preseason, "pre-saison", &fields).await
}
