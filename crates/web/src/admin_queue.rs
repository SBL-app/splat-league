//! Back-office `/admin/a-traiter` : file « à traiter » du staff (litiges, décisions du staff) et corrections de score.
//!
//! Chaque route passe par `require_role(Staff)` ; l'élément traité doit appartenir à l'organisation courante (404 sinon).
//! Section « Mouvements » (#76) : `admin/queue_moves.html`. La section « Reports » (#79) s'ajoute dans `queue_page` :
//! un partiel `admin/queue_*.html` et un appel de service.
//! Sélection manuelle des parties importées (#192) : `/admin/a-traiter/{match_id}/parties`.

use std::collections::HashMap;

use askama::Template;
use axum::Form;
use axum::extract::{OriginalUri, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum_extra::extract::CookieJar;
use jiff::tz::TimeZone;
use serde::Deserialize;
use splat_core::postpone::StaffReason;
use splat_core::splatoon::{Mode, STAGES};
use splat_core::{Game, Side};
use splat_db::legacy_claims::list_claims;
use splat_db::moves::{decide_move, pending_moves};
use splat_db::postponements::{self, QueuePostponement};
use splat_db::scores::{self, Outcome};
use splat_db::staff_queue::{self, MatchHead};
use splat_db::standings::list_seasons_with_divisions;
use splat_db::week_config::{WeekConfig, week_config};
use splat_db::{Error, LegacyClaimStatus, MatchKind, MatchStatus, SeasonStatus};
use uuid::Uuid;

use crate::auth::{Role, current_organization, require_role};
use crate::legacy_claims::{ClaimRow, claim_row};
use crate::pages::{Viewer, viewer_of};
use crate::public::{fmt_date, fmt_datetime};
use crate::team::{MoveRow, move_row};
use crate::ui::BreadcrumbItem;
use crate::{AppError, AppState, render};

const BASE: &str = "/admin/a-traiter";

fn not_found() -> AppError {
    AppError::status(StatusCode::NOT_FOUND, "Page introuvable")
}

fn reason_label(r: StaffReason) -> &'static str {
    match r {
        StaffReason::BothOverQuota => "Deux équipes hors quota de reports",
        StaffReason::ScheduledNotPlayed => "Match planifié mais non joué",
        StaffReason::CatchupNotPlayed => "Non joué à la fin du rattrapage",
        StaffReason::PlayoffNotPlayed => "Playoff non joué (forfait d'une seule équipe)",
    }
}

fn score_label(a: &str, b: &str, s: Option<splat_core::score::Score>) -> String {
    s.map_or_else(|| "–".into(), |s| format!("{a} {} – {} {b}", s.a, s.b))
}

// ---------- /admin/a-traiter ----------

struct DisputeView {
    match_id: Uuid,
    division: String,
    teams: String,
    score: String,
    reason: String,
    by: String,
}

struct DecisionView {
    match_id: Uuid,
    division: String,
    teams: String,
    reason: &'static str,
    when: String,
    /// Faux si le match est déjà en rattrapage (le report staff le refuserait).
    can_postpone: bool,
}

struct PostponementRow {
    id: Uuid,
    match_id: Uuid,
    division: String,
    teams: String,
    requested_by: String,
    when: String,
    /// Semaine de rattrapage de destination.
    destination: String,
}

fn postponement_row(p: QueuePostponement, tz: &TimeZone) -> PostponementRow {
    let destination = match (p.catchup_index, p.catchup_starts_at, p.catchup_ends_at) {
        (Some(i), Some(s), Some(e)) => format!("Semaine {i} (rattrapage), du {} au {}", fmt_date(&s, tz), fmt_date(&e, tz)),
        _ => "Aucune semaine de rattrapage".into(),
    };
    PostponementRow {
        id: p.id,
        match_id: p.match_id,
        division: p.division_name,
        teams: format!("{} contre {}", p.team_a, p.team_b),
        requested_by: p.requested_by,
        when: fmt_datetime(&p.created_at, tz),
        destination,
    }
}

#[derive(Template)]
#[template(path = "admin/queue.html")]
struct QueuePage {
    user: Option<Viewer>,
    crumbs: Vec<BreadcrumbItem>,
    divisions: Vec<(Uuid, String)>,
    /// Valeur du filtre : `""` (mes divisions), `toutes` ou l'id d'une division.
    selected: String,
    disputes: Vec<DisputeView>,
    decisions: Vec<DecisionView>,
    postponements: Vec<PostponementRow>,
    /// Refus du service sur une décision de report, affiché dans la section « Reports ».
    postponement_error: String,
    moves: Vec<MoveRow>,
    move_error: Option<String>,
    /// Refus du service sur un report staff, affiché dans la section « Décisions du staff ».
    decision_error: String,
    claims: Vec<ClaimRow>,
    decided_claims: Vec<ClaimRow>,
    claim_error: String,
}

/// File réaffichée après un refus du service sur un rattachement d'ancien joueur.
pub(crate) async fn page_with_claim_error(
    state: &AppState,
    user: crate::auth::User,
    error: String,
) -> Result<impl Template, AppError> {
    let mut t = queue_page(state, user, String::new(), String::new(), None, String::new()).await?;
    t.claim_error = error;
    Ok(t)
}

#[derive(Deserialize)]
pub struct QueueQuery {
    division: Option<String>,
}

pub async fn queue(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Query(q): Query<QueueQuery>,
) -> Result<Response, AppError> {
    let user = require_role(&state, &jar, &uri, Role::Staff).await?;
    let t = queue_page(&state, user, q.division.unwrap_or_default(), String::new(), None, String::new()).await?;
    Ok(render(&t).into_response())
}

async fn queue_page(
    state: &AppState,
    user: crate::auth::User,
    selected: String,
    postponement_error: String,
    move_error: Option<String>,
    decision_error: String,
) -> Result<QueuePage, AppError> {
    let org = current_organization(state).await?;
    let tz = TimeZone::get(&org.timezone).unwrap_or(TimeZone::UTC);
    // Par défaut : les divisions dont l'utilisateur est référent, sinon toutes.
    let filter: Option<Vec<Uuid>> = match selected.as_str() {
        "toutes" => None,
        "" => Some(staff_queue::referent_divisions(&state.db, org.id, user.id).await?).filter(|d| !d.is_empty()),
        raw => Some(vec![raw.parse().map_err(|_| not_found())?]),
    };
    let divisions = list_seasons_with_divisions(&state.db, org.id)
        .await?
        .into_iter()
        .filter(|s| matches!(s.status, SeasonStatus::Registration | SeasonStatus::Running))
        .flat_map(|s| s.divisions.into_iter().map(move |d| (d.id, format!("{} – {}", s.name, d.name))))
        .collect();
    let disputes = staff_queue::queue_disputes(&state.db, org.id, filter.as_deref())
        .await?
        .into_iter()
        .map(|d| DisputeView {
            match_id: d.match_id,
            score: score_label(&d.team_a, &d.team_b, d.score),
            teams: format!("{} contre {}", d.team_a, d.team_b),
            division: d.division_name,
            reason: d.reason,
            by: d.opened_by.unwrap_or_else(|| "–".into()),
        })
        .collect();
    let decisions = staff_queue::queue_decisions(&state.db, org.id, filter.as_deref())
        .await?
        .into_iter()
        .map(|d| DecisionView {
            match_id: d.match_id,
            teams: format!("{} contre {}", d.team_a, d.team_b),
            division: d.division_name,
            can_postpone: !d.in_catchup,
            reason: reason_label(d.reason),
            when: d.scheduled_at.map_or_else(|| "à planifier".into(), |t| fmt_datetime(&t, &tz)),
        })
        .collect();
    let postponements = postponements::queue_postponements(&state.db, org.id, filter.as_deref())
        .await?
        .into_iter()
        .map(|p| postponement_row(p, &tz))
        .collect();
    let moves = match &filter {
        None => pending_moves(&state.db, org.id, None).await?,
        Some(divs) => {
            let mut all: Vec<splat_db::moves::MoveInfo> = vec![];
            for d in divs {
                for m in pending_moves(&state.db, org.id, Some(*d)).await? {
                    if !all.iter().any(|a| a.id == m.id) {
                        all.push(m);
                    }
                }
            }
            all
        }
    };
    let moves = moves.into_iter().map(|m| move_row(m, &tz)).collect();
    // Sans filtre de division : les saisons concernées sont terminées.
    let (claims, decided_claims) = list_claims(&state.db, org.id, None)
        .await?
        .into_iter()
        .map(claim_row)
        .partition(|c| c.status == LegacyClaimStatus::Pending);
    Ok(QueuePage {
        user: Some(viewer_of(state, user).await?),
        crumbs: vec![BreadcrumbItem::link("Admin", "/admin"), BreadcrumbItem::current("À traiter")],
        divisions,
        selected,
        disputes,
        decisions,
        postponements,
        postponement_error,
        moves,
        move_error,
        decision_error,
        claims,
        decided_claims,
        claim_error: String::new(),
    })
}

// ---------- /admin/a-traiter/reports/{id}/{valider,refuser} ----------

pub async fn postponement_approve(
    s: State<AppState>,
    j: CookieJar,
    u: OriginalUri,
    p: Path<String>,
) -> Result<Response, AppError> {
    decide_postponement_post(s, j, u, p, true).await
}

pub async fn postponement_reject(
    s: State<AppState>,
    j: CookieJar,
    u: OriginalUri,
    p: Path<String>,
) -> Result<Response, AppError> {
    decide_postponement_post(s, j, u, p, false).await
}

/// Valider envoie le match dans la première semaine de rattrapage de la division ; refus du service → file en 422.
async fn decide_postponement_post(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(raw): Path<String>,
    approve: bool,
) -> Result<Response, AppError> {
    let user = require_role(&state, &jar, &uri, Role::Staff).await?;
    let id: Uuid = raw.parse().map_err(|_| not_found())?;
    let org = current_organization(&state).await?;
    if postponements::postponement_organization(&state.db, id).await? != Some(org.id) {
        return Err(not_found());
    }
    let error = match postponements::decide_postponement(&state.db, id, user.id, approve, jiff::Timestamp::now()).await {
        Ok(()) => return Ok(Redirect::to(BASE).into_response()),
        Err(Error::PostponementNotFound) => return Err(not_found()),
        Err(Error::PostponementWrongState) => "Ce report a déjà été traité.",
        Err(Error::WeekNotFound) => "Aucune semaine de rattrapage dans cette division : crée-la avant de valider ce report.",
        Err(e) => return Err(e.into()),
    };
    let t = queue_page(&state, user, String::new(), error.into(), None, String::new()).await?;
    Ok((StatusCode::UNPROCESSABLE_ENTITY, render(&t)).into_response())
}

// ---------- /admin/a-traiter/mouvements/{move_id}/… ----------

pub async fn move_approve_post(s: State<AppState>, j: CookieJar, u: OriginalUri, p: Path<String>) -> Result<Response, AppError> {
    decide(s, j, u, p, true).await
}

pub async fn move_reject_post(s: State<AppState>, j: CookieJar, u: OriginalUri, p: Path<String>) -> Result<Response, AppError> {
    decide(s, j, u, p, false).await
}

/// Validation ou refus d'un mouvement en attente du staff ; refus du service → file en 422 avec le motif.
async fn decide(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(raw): Path<String>,
    approve: bool,
) -> Result<Response, AppError> {
    let user = require_role(&state, &jar, &uri, Role::Staff).await?;
    let id: Uuid = raw.parse().map_err(|_| not_found())?;
    let org = current_organization(&state).await?;
    // Cloisonnement : seul un mouvement en attente de l'organisation courante se traite ici.
    if !pending_moves(&state.db, org.id, None).await?.iter().any(|m| m.id == id) {
        return Err(AppError::status(StatusCode::NOT_FOUND, "Mouvement introuvable ou déjà traité"));
    }
    match decide_move(&state.db, id, user.id, approve, jiff::Timestamp::now()).await {
        Ok(_) => Ok(Redirect::to(BASE).into_response()),
        Err(Error::Sqlx(e)) => Err(e.into()),
        Err(e) => {
            let t = queue_page(&state, user, String::new(), String::new(), Some(e.to_string()), String::new()).await?;
            Ok((StatusCode::UNPROCESSABLE_ENTITY, render(&t)).into_response())
        }
    }
}

// ---------- /admin/a-traiter/{match_id}/reporter ----------

/// Report en rattrapage décidé par le staff (E13) : hors quota des équipes ; refus du service → file en 422.
pub async fn staff_postpone_post(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(raw): Path<String>,
) -> Result<Response, AppError> {
    let user = require_role(&state, &jar, &uri, Role::Staff).await?;
    let (id, _) = load(&state, &raw).await?;
    let error = match postponements::staff_postpone(&state.db, id, user.id, jiff::Timestamp::now()).await {
        Ok(()) => return Ok(Redirect::to(BASE).into_response()),
        Err(Error::MatchNotFound) => return Err(not_found()),
        Err(Error::AlreadyInCatchup) => "Le match est déjà en semaine de rattrapage.",
        Err(Error::MatchNotPostponable) => "Seul un match en décision du staff, planifié ou non planifié peut être reporté.",
        Err(Error::WeekNotFound) => "Aucune semaine de rattrapage dans cette division : crée-la avant de reporter ce match.",
        Err(e) => return Err(e.into()),
    };
    let t = queue_page(&state, user, String::new(), String::new(), None, error.into()).await?;
    Ok((StatusCode::UNPROCESSABLE_ENTITY, render(&t)).into_response())
}

// ---------- /admin/a-traiter/{match_id} ----------

struct GameRow {
    number: i32,
    mode: String,
    stage: String,
    winner: String,
}

#[derive(Template)]
#[template(path = "admin/queue_match.html")]
struct MatchPage {
    user: Option<Viewer>,
    crumbs: Vec<BreadcrumbItem>,
    match_id: Uuid,
    title: String,
    resolution_hint: &'static str,
    head: MatchHead,
    status: MatchStatus,
    disputed: bool,
    current_score: String,
    dispute_reason: Option<String>,
    rows: Vec<GameRow>,
    modes: Vec<(&'static str, &'static str)>,
    stages: Vec<(&'static str, &'static str)>,
    resolution: String,
    error: Option<String>,
}

/// Match de l'organisation courante ; un match d'une autre organisation est « introuvable ».
async fn load(state: &AppState, raw: &str) -> Result<(Uuid, MatchHead), AppError> {
    let id: Uuid = raw.parse().map_err(|_| not_found())?;
    let org = current_organization(state).await?;
    let mut conn = state.db.acquire().await?;
    let head = staff_queue::match_head(&mut conn, id).await?.filter(|h| h.organization_id == org.id).ok_or_else(not_found)?;
    Ok((id, head))
}

/// Lignes du formulaire : valeurs saisies, sinon manches enregistrées, sinon configuration de la semaine.
async fn default_rows(state: &AppState, id: Uuid, head: &MatchHead) -> Result<Vec<GameRow>, AppError> {
    let mut rows: Vec<GameRow> = (1..=7)
        .map(|number| GameRow { number, mode: Mode::SZ.code().into(), stage: STAGES[0].id.into(), winner: String::new() })
        .collect();
    if let Some(WeekConfig::Imposed { games }) = week_config(&state.db, head.week_id).await? {
        for (n, mode, stage) in games {
            if let Some(r) = rows.get_mut(n as usize - 1) {
                (r.mode, r.stage) = (mode.code().into(), stage);
            }
        }
    }
    for g in scores::match_result(&state.db, id).await?.games.into_iter().filter(|g| (1..=7).contains(&g.number)) {
        rows[g.number as usize - 1] =
            GameRow { number: g.number, mode: g.mode.code().into(), stage: g.stage, winner: g.winner.code().into() };
    }
    Ok(rows)
}

async fn match_page(
    state: &AppState,
    user: crate::auth::User,
    (id, head): (Uuid, MatchHead),
    rows: Option<Vec<GameRow>>,
    resolution: String,
    error: Option<String>,
) -> Result<MatchPage, AppError> {
    let result = scores::match_result(&state.db, id).await?;
    let rows = match rows {
        Some(r) => r,
        None => default_rows(state, id, &head).await?,
    };
    Ok(MatchPage {
        user: Some(viewer_of(state, user).await?),
        crumbs: vec![
            BreadcrumbItem::link("Admin", "/admin"),
            BreadcrumbItem::link("À traiter", BASE),
            BreadcrumbItem::current(format!("{} contre {}", head.team_a, head.team_b)),
        ],
        match_id: id,
        title: format!("{} contre {}", head.team_a, head.team_b),
        resolution_hint: if head.status == MatchStatus::Disputed { "Obligatoire pour un litige." } else { "Facultative." },
        current_score: score_label(&head.team_a, &head.team_b, result.score),
        dispute_reason: result.dispute.filter(|d| d.status == splat_db::DisputeStatus::Open).map(|d| d.reason),
        status: head.status,
        disputed: head.status == MatchStatus::Disputed,
        head,
        rows,
        modes: Mode::ALL.iter().map(|m| (m.code(), m.name())).collect(),
        stages: STAGES.iter().map(|s| (s.id, s.name)).collect(),
        resolution,
        error,
    })
}

pub async fn match_get(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(raw): Path<String>,
) -> Result<Response, AppError> {
    let user = require_role(&state, &jar, &uri, Role::Staff).await?;
    let m = load(&state, &raw).await?;
    Ok(render(&match_page(&state, user, m, None, String::new(), None).await?).into_response())
}

/// Lignes saisies : manches sans vainqueur ignorées.
fn parse_games(form: &HashMap<String, String>) -> Result<(Vec<GameRow>, Vec<Game>), String> {
    let get = |k: String| form.get(&k).map(|s| s.trim().to_string()).unwrap_or_default();
    let (mut rows, mut games) = (vec![], vec![]);
    for number in 1..=7 {
        let row = GameRow {
            number,
            mode: get(format!("mode_{number}")),
            stage: get(format!("stage_{number}")),
            winner: get(format!("winner_{number}")),
        };
        if !row.winner.is_empty() {
            let bad = |what: &str| format!("Manche {number} : {what} invalide.");
            games.push(Game {
                number,
                mode: Mode::parse(&row.mode).ok_or_else(|| bad("mode"))?,
                stage: STAGES.iter().find(|s| s.id == row.stage).map(|s| s.id.to_string()).ok_or_else(|| bad("carte"))?,
                winner: Side::parse(&row.winner).ok_or_else(|| bad("vainqueur"))?,
            });
        }
        rows.push(row);
    }
    Ok((rows, games))
}

#[derive(Clone, Copy)]
enum Action {
    Keep,
    Score,
    Forfeit,
}

pub async fn keep_post(
    s: State<AppState>,
    j: CookieJar,
    u: OriginalUri,
    p: Path<String>,
    f: Form<HashMap<String, String>>,
) -> Result<Response, AppError> {
    act(s, j, u, p, f, Action::Keep).await
}

pub async fn score_post(
    s: State<AppState>,
    j: CookieJar,
    u: OriginalUri,
    p: Path<String>,
    f: Form<HashMap<String, String>>,
) -> Result<Response, AppError> {
    act(s, j, u, p, f, Action::Score).await
}

pub async fn forfeit_post(
    s: State<AppState>,
    j: CookieJar,
    u: OriginalUri,
    p: Path<String>,
    f: Form<HashMap<String, String>>,
) -> Result<Response, AppError> {
    act(s, j, u, p, f, Action::Forfeit).await
}

/// Une décision : erreur de saisie ou refus du service → page du match en 422, sinon retour à la file.
async fn act(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(raw): Path<String>,
    Form(form): Form<HashMap<String, String>>,
    action: Action,
) -> Result<Response, AppError> {
    let user = require_role(&state, &jar, &uri, Role::Staff).await?;
    let (id, head) = load(&state, &raw).await?;
    let resolution = form.get("resolution").map(|s| s.trim().to_string()).unwrap_or_default();
    let (rows, outcome) = match action {
        Action::Keep => (None, None),
        Action::Forfeit => match form.get("loser").and_then(|l| Side::parse(l)) {
            Some(loser) => (None, Some(Ok(Outcome::Forfeit(loser)))),
            None => (None, Some(Err("Choisissez l'équipe perdante.".to_string()))),
        },
        Action::Score => match parse_games(&form) {
            Ok((rows, games)) => (Some(rows), Some(Ok(Outcome::Games(games)))),
            Err(e) => (None, Some(Err(e))),
        },
    };
    let error = {
        match outcome {
            Some(Err(e)) => Some(e),
            Some(Ok(o)) => {
                let r = (!resolution.is_empty()).then_some(resolution.as_str());
                svc(scores::staff_set_result(&state.db, id, user.id, o, r, jiff::Timestamp::now()).await)?
            }
            None => svc(scores::resolve_dispute_keep_score(&state.db, id, user.id, &resolution).await)?,
        }
    };
    match error {
        None => {
            if head.kind == MatchKind::Playoff {
                splat_db::playoffs::advance_playoffs(&state.db, head.division_id).await?;
            }
            Ok(Redirect::to(BASE).into_response())
        }
        Some(e) => {
            let t = match_page(&state, user, (id, head), rows, resolution, Some(e)).await?;
            Ok((StatusCode::UNPROCESSABLE_ENTITY, render(&t)).into_response())
        }
    }
}

/// `None` : succès ; `Some(message)` : refus métier à afficher ; erreur SQL → 500 ; match introuvable → 404.
fn svc(r: splat_db::Result<()>) -> Result<Option<String>, AppError> {
    match r {
        Ok(()) => Ok(None),
        Err(Error::Sqlx(e)) => Err(e.into()),
        Err(Error::MatchNotFound) => Err(not_found()),
        Err(e) => Ok(Some(e.to_string())),
    }
}

// ---------- /admin/a-traiter/{match_id}/parties ----------

struct BattleRow {
    id: String,
    when: String,
    mode: Mode,
    stage: String,
    /// Joueurs de chaque équipe détectée, et si elle a gagné la partie.
    teams: [(String, bool); 2],
    game_number: Option<i32>,
    checked: bool,
}

#[derive(Template)]
#[template(path = "admin/queue_battles.html")]
struct BattlesPage {
    user: Option<Viewer>,
    crumbs: Vec<BreadcrumbItem>,
    match_id: Uuid,
    match_label: String,
    battles: Vec<BattleRow>,
    error: String,
}

/// `selected` : parties cochées à réafficher ; `None` : celles déjà associées à une manche.
async fn battles_page(
    state: &AppState,
    user: crate::auth::User,
    (id, head): (Uuid, MatchHead),
    selected: Option<&[String]>,
    error: String,
) -> Result<BattlesPage, AppError> {
    let org = current_organization(state).await?;
    let tz = TimeZone::get(&org.timezone).unwrap_or(TimeZone::UTC);
    let battles = splat_db::import::imported_battles_of(&state.db, id)
        .await?
        .into_iter()
        .map(|b| {
            let team = |i: usize| {
                let names: Vec<&str> = b.battle.teams[i].iter().map(|p| p.name.as_str()).collect();
                (names.join(", "), usize::from(b.battle.winner) == i)
            };
            BattleRow {
                checked: selected.map_or(b.game_number.is_some(), |s| s.contains(&b.battle_id)),
                when: fmt_datetime(&b.played_at, &tz),
                mode: b.battle.mode,
                stage: splat_core::splatoon::stage_name(&b.battle.stage).unwrap_or(&b.battle.stage).to_string(),
                teams: [team(0), team(1)],
                game_number: b.game_number,
                id: b.battle_id,
            }
        })
        .collect();
    let title = format!("{} contre {}", head.team_a, head.team_b);
    Ok(BattlesPage {
        user: Some(viewer_of(state, user).await?),
        crumbs: vec![
            BreadcrumbItem::link("Admin", "/admin"),
            BreadcrumbItem::link("À traiter", BASE),
            BreadcrumbItem::link(title.clone(), format!("{BASE}/{id}")),
            BreadcrumbItem::current("Parties importées"),
        ],
        match_id: id,
        match_label: title,
        battles,
        error,
    })
}

pub async fn battles_get(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(raw): Path<String>,
) -> Result<Response, AppError> {
    let user = require_role(&state, &jar, &uri, Role::Staff).await?;
    let m = load(&state, &raw).await?;
    Ok(render(&battles_page(&state, user, m, None, String::new()).await?).into_response())
}

/// Sélection staff (secours de l'import) : seules les parties conservées pour ce match sont acceptées
/// (`select_battles_by_staff` refuse toute autre). Match décidé → file ; sélection incomplète ou refusée → page en 422.
pub async fn battles_post(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(raw): Path<String>,
    Form(form): Form<Vec<(String, String)>>,
) -> Result<Response, AppError> {
    let user = require_role(&state, &jar, &uri, Role::Staff).await?;
    let (id, head) = load(&state, &raw).await?;
    let ids: Vec<String> = form.into_iter().filter(|(k, _)| k == "battle").map(|(_, v)| v).collect();
    let error = if ids.is_empty() {
        "Choisissez au moins une partie.".to_string()
    } else {
        match splat_db::import::select_battles_by_staff(&state.db, id, user.id, &ids).await {
            Ok(splat_db::import::ImportOutcome::Decided(_)) => {
                if head.kind == MatchKind::Playoff {
                    splat_db::playoffs::advance_playoffs(&state.db, head.division_id).await?;
                }
                return Ok(Redirect::to(BASE).into_response());
            }
            Ok(splat_db::import::ImportOutcome::Pending) => {
                "Sélection enregistrée, mais aucune équipe n'atteint 4 victoires : le match n'est pas décidé.".to_string()
            }
            Err(Error::MatchNotFound) => return Err(not_found()),
            Err(Error::Import(e) | Error::InvalidTransition(e)) => format!("Sélection refusée : {e}."),
            Err(e) => return Err(e.into()),
        }
    };
    let t = battles_page(&state, user, (id, head), Some(&ids), error).await?;
    Ok((StatusCode::UNPROCESSABLE_ENTITY, render(&t)).into_response())
}
