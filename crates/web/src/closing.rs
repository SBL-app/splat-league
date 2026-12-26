//! `/admin/saisons/{id}/cloture` (admin) : rapport de clôture, matchs de départage, passage en « terminée ».

use askama::Template;
use axum::Form;
use axum::extract::{OriginalUri, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum_extra::extract::CookieJar;
use splat_db::closing::{self, ClosingReport, PendingMatch};
use splat_db::standings::StandingLine;
use splat_db::{SeasonKind, SeasonStatus};
use uuid::Uuid;

use crate::admin::{page, parent, svc, uuid};
use crate::auth::{Role, current_organization, require_role};
use crate::pages::{Viewer, viewer_of};
use crate::ui::BreadcrumbItem;
use crate::{AppError, AppState};

struct TieView {
    rank: usize,
    names: String,
    /// (valeur `a:b`, libellé) de chaque paire possible du groupe.
    pairs: Vec<(String, String)>,
}

struct DivisionView {
    id: Uuid,
    name: String,
    pending: Vec<PendingMatch>,
    ties: Vec<TieView>,
    rows: Vec<RankedLine>,
    playoffs_not_started: bool,
}

/// `RankBadge` attend un rang `i32`.
struct RankedLine {
    rank: i32,
    line: StandingLine,
}

#[derive(Template)]
#[template(path = "admin/cloture.html")]
struct ClosingPage {
    user: Option<Viewer>,
    crumbs: Vec<BreadcrumbItem>,
    season_id: Uuid,
    season_name: String,
    tournament: bool,
    close_label: &'static str,
    running: bool,
    status_label: &'static str,
    divisions: Vec<DivisionView>,
    /// Matchs non terminés, toutes divisions confondues : ils empêchent la clôture.
    pending: usize,
    error: Option<String>,
}

/// Rapport d'une saison de l'organisation courante, ou 404.
async fn report(state: &AppState, season_id: &str) -> Result<ClosingReport, AppError> {
    let org = current_organization(state).await?;
    let r = svc(closing::season_closing_report(&state.db, uuid(season_id)?).await)?
        .map_err(|e| AppError::status(StatusCode::NOT_FOUND, e))?;
    if r.season.organization_id != org.id {
        return Err(AppError::status(StatusCode::NOT_FOUND, "saison introuvable"));
    }
    Ok(r)
}

fn render_page(user: Viewer, r: ClosingReport, error: Option<String>) -> Response {
    let pending = r.divisions.iter().map(|d| d.pending.len()).sum();
    let divisions = r
        .divisions
        .into_iter()
        .map(|d| DivisionView {
            id: d.standings.division.id,
            name: d.standings.division.name.clone(),
            pending: d.pending,
            ties: d
                .ties
                .iter()
                .map(|g| TieView {
                    rank: g[0].row.rank,
                    names: g.iter().map(|l| l.team_name.as_str()).collect::<Vec<_>>().join(", "),
                    pairs: g
                        .iter()
                        .enumerate()
                        .flat_map(|(i, a)| {
                            g[i + 1..].iter().map(move |b| {
                                (
                                    format!("{}:{}", a.row.team_id, b.row.team_id),
                                    format!("{} contre {}", a.team_name, b.team_name),
                                )
                            })
                        })
                        .collect(),
                })
                .collect(),
            playoffs_not_started: d.playoffs_not_started,
            rows: d.final_rows.into_iter().map(|line| RankedLine { rank: line.row.rank as i32, line }).collect(),
        })
        .collect();
    let s = r.season;
    let tournament = s.kind == SeasonKind::Tournament;
    let t = ClosingPage {
        user: Some(user),
        crumbs: vec![
            BreadcrumbItem::link("Admin", "/admin"),
            BreadcrumbItem::link("Saisons", "/admin/saisons"),
            BreadcrumbItem::link(s.name.clone(), format!("/admin/saisons/{}", s.id)),
            BreadcrumbItem::current("Clôture"),
        ],
        season_id: s.id,
        season_name: s.name,
        tournament,
        close_label: if tournament { "Clore le tournoi" } else { "Clore la saison" },
        running: s.status == SeasonStatus::Running,
        status_label: s.status.label(),
        divisions,
        pending,
        error: error.clone(),
    };
    page(if error.is_some() { StatusCode::UNPROCESSABLE_ENTITY } else { StatusCode::OK }, &t)
}

pub async fn show(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<String>,
) -> Result<Response, AppError> {
    let user = require_role(&state, &jar, &uri, Role::Admin).await?;
    let r = report(&state, &id).await?;
    Ok(render_page(viewer_of(&state, user).await?, r, None))
}

/// Succès : retour à l'écran ; erreur métier : l'écran avec le motif (422).
async fn outcome<T>(state: &AppState, user: Viewer, id: &str, result: Result<T, String>) -> Result<Response, AppError> {
    match result {
        Ok(_) => Ok(Redirect::to(&format!("/admin/saisons/{id}/cloture")).into_response()),
        Err(msg) => Ok(render_page(user, report(state, id).await?, Some(msg))),
    }
}

/// POST `division_id`, `starts_on` (lundi), `pair` répété (`a:b`).
pub async fn tiebreak_post(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<String>,
    Form(form): Form<Vec<(String, String)>>,
) -> Result<Response, AppError> {
    let user = require_role(&state, &jar, &parent(&uri, 4), Role::Admin).await?;
    let r = report(&state, &id).await?;
    let field = |k: &str| form.iter().find(|(key, _)| key == k).map(|(_, v)| v.trim()).unwrap_or("");
    let division =
        field("division_id").parse::<Uuid>().ok().filter(|d| r.divisions.iter().any(|x| x.standings.division.id == *d));
    let Some(division) = division else { return Err(AppError::status(StatusCode::BAD_REQUEST, "Division inconnue")) };
    let pairs: Option<Vec<(Uuid, Uuid)>> = form
        .iter()
        .filter(|(k, _)| k == "pair")
        .map(|(_, v)| {
            let (a, b) = v.split_once(':')?;
            Some((a.parse().ok()?, b.parse().ok()?))
        })
        .collect();
    let Some(pairs) = pairs else { return Err(AppError::status(StatusCode::BAD_REQUEST, "Paire invalide")) };
    let result = svc(closing::create_tiebreak_matches(&state.db, division, &pairs, field("starts_on"), user.id).await)?;
    outcome(&state, viewer_of(&state, user).await?, &id, result).await
}

pub async fn finish_post(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<String>,
) -> Result<Response, AppError> {
    let user = require_role(&state, &jar, &parent(&uri, 4), Role::Admin).await?;
    let sid = report(&state, &id).await?.season.id;
    let result = svc(closing::finish_season(&state.db, sid, jiff::Timestamp::now()).await)?;
    outcome(&state, viewer_of(&state, user).await?, &id, result).await
}
