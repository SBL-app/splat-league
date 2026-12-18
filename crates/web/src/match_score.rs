//! Section « Score » de la page de match (SPEC §10) : saisie manche par manche en cartes imposées,
//! validation ou contestation par le capitaine adverse. La décision sur un litige se prend dans `/admin/a-traiter`.

use std::collections::HashMap;

use axum::Form;
use axum::extract::{OriginalUri, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum_extra::extract::CookieJar;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use splat_core::Side;
use splat_core::score::ScoreError;
use splat_db::public::MatchPage;
use splat_db::scores::{confirm_score, contest_score, match_result, reporter_team, submit_score};
use splat_db::teams::captain_side;
use splat_db::week_config::{WeekConfig, week_config};
use splat_db::{Error, MapMode, MatchStatus, ts};
use uuid::Uuid;

use crate::auth::{User, require_user};
use crate::public::{fmt_datetime, match_page_html};
use crate::{AppError, AppState};

/// Erreur métier à afficher dans la section, avec la saisie à reproposer (`g1`..`g7`, `reason`).
pub struct ScoreFlash {
    pub error: String,
    pub form: HashMap<String, String>,
}

pub struct ScoreRow {
    pub(crate) number: i32,
    pub(crate) mode: &'static str,
    pub(crate) stage: String,
    /// `A`, `B` ou vide (non jouée).
    pub(crate) winner: String,
}

/// Données du gabarit `match/score.html`, inclus par la page du match.
pub struct ScoreSection {
    pub(crate) match_id: Uuid,
    pub(crate) team_a: String,
    pub(crate) team_b: String,
    pub(crate) pickban: bool,
    pub(crate) not_configured: bool,
    /// Formulaire de saisie (vide : pas de formulaire).
    pub(crate) rows: Vec<ScoreRow>,
    /// Staff non capitaine, cartes imposées : la saisie revient aux capitaines.
    pub(crate) awaiting_captain: bool,
    pub(crate) awaiting: bool,
    pub(crate) can_validate: bool,
    /// Score soumis : `Alpha 4 – 2 Bravo`.
    pub(crate) submitted: String,
    pub(crate) deadline: String,
    pub(crate) disputed: bool,
    pub(crate) reason: String,
    pub(crate) staff: bool,
    pub(crate) error: String,
    pub(crate) form_reason: String,
}

/// `None` hors capitaines des deux équipes et staff, et hors états concernés par la saisie.
pub async fn section(
    state: &AppState,
    user: Option<&User>,
    m: &MatchPage,
    tz: &TimeZone,
    flash: Option<ScoreFlash>,
) -> Result<Option<ScoreSection>, AppError> {
    let Some(user) = user else { return Ok(None) };
    let side = {
        let mut conn = state.db.acquire().await?;
        captain_side(&mut conn, user.id, m.team_a.season_team_id, m.team_b.season_team_id).await?
    };
    let staff = user.roles.staff;
    if side.is_none() && !staff {
        return Ok(None);
    }
    let (error, form) = flash.map(|f| (f.error, f.form)).unwrap_or_default();
    let mut sec = ScoreSection {
        match_id: m.id,
        team_a: m.team_a.name.clone(),
        team_b: m.team_b.name.clone(),
        pickban: false,
        not_configured: false,
        rows: vec![],
        awaiting_captain: false,
        awaiting: false,
        can_validate: false,
        submitted: String::new(),
        deadline: String::new(),
        disputed: false,
        reason: String::new(),
        staff,
        error,
        form_reason: form.get("reason").cloned().unwrap_or_default(),
    };
    match m.status {
        MatchStatus::Scheduled | MatchStatus::InProgress => {
            if m.week.map_mode == MapMode::Pickban {
                sec.pickban = true;
            } else if let Some(WeekConfig::Imposed { games }) = week_config(&state.db, m.week.id).await? {
                if side.is_some() {
                    sec.rows = games
                        .into_iter()
                        .map(|(number, mode, stage)| ScoreRow {
                            number,
                            mode: mode.name(),
                            stage: splat_core::splatoon::stage_name(&stage).unwrap_or(&stage).to_string(),
                            winner: form.get(&format!("g{number}")).cloned().unwrap_or_default(),
                        })
                        .collect();
                } else {
                    sec.awaiting_captain = true;
                }
            } else {
                sec.not_configured = true;
            }
        }
        MatchStatus::AwaitingValidation => {
            let r = match_result(&state.db, m.id).await?;
            sec.awaiting = true;
            if let Some(sc) = r.score {
                sec.submitted = format!("{} {} – {} {}", m.team_a.name, sc.a, sc.b, m.team_b.name);
            }
            sec.deadline = r.validation_deadline.map(|d| fmt_datetime(&ts(d), tz)).unwrap_or_default();
            // Même règle que le service : équipe de l'auteur, même s'il l'a quittée depuis.
            let (ta, tb) = (m.team_a.season_team_id, m.team_b.season_team_id);
            let reporter_side = match r.reported_by {
                Some(u) => {
                    let mut conn = state.db.acquire().await?;
                    reporter_team(&mut conn, u, ta, tb).await?.map(|t| if t == ta { Side::A } else { Side::B })
                }
                None => None,
            };
            sec.can_validate = side.is_some()
                && reporter_side.is_some()
                && side != reporter_side
                && r.validation_deadline.is_none_or(|d| d > Timestamp::now());
        }
        MatchStatus::Disputed => {
            sec.disputed = true;
            sec.reason = match_result(&state.db, m.id).await?.dispute.map(|d| d.reason).unwrap_or_default();
        }
        // Hors saisie : la section n'apparaît que pour afficher un refus (ex. score déjà validé).
        _ if sec.error.is_empty() => return Ok(None),
        _ => {}
    }
    Ok(Some(sec))
}

fn parse_id(id: &str) -> Result<Uuid, AppError> {
    id.parse().map_err(|_| AppError::status(StatusCode::NOT_FOUND, "Match introuvable"))
}

fn score_message(e: ScoreError) -> &'static str {
    match e {
        ScoreError::Empty => "Aucune manche saisie.",
        ScoreError::NonConsecutive => "Manches non consécutives : saisis les manches dans l'ordre, sans trou.",
        ScoreError::GameAfterDecided => "Manche jouée après la fin du match.",
        ScoreError::Undecided => "Aucune équipe n'a 4 manches.",
    }
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

/// Succès : retour à la page du match. Pas capitaine (adverse) : 403. Autre refus métier : 422, message dans la section.
async fn finish(
    state: &AppState,
    jar: &CookieJar,
    match_id: Uuid,
    form: HashMap<String, String>,
    r: Result<(), Error>,
) -> Result<Response, AppError> {
    let error = match r {
        Ok(()) => return Ok(Redirect::to(&format!("/matchs/{match_id}")).into_response()),
        Err(e @ (Error::NotCaptain | Error::NotOpponentCaptain)) => {
            return Err(AppError::status(StatusCode::FORBIDDEN, e.to_string()));
        }
        Err(Error::MatchNotFound) => return Err(AppError::status(StatusCode::NOT_FOUND, "Match introuvable")),
        Err(Error::InvalidScore(e)) => score_message(e).into(),
        Err(Error::EmptyReason) => "Le motif de la contestation est obligatoire.".into(),
        Err(Error::InvalidTransition(msg)) => format!("{}.", capitalize(&msg)),
        Err(e @ (Error::MatchNotPlayable | Error::PickbanMatch | Error::WeekNotConfigured)) => {
            format!("{}.", capitalize(&e.to_string()))
        }
        Err(e) => return Err(e.into()),
    };
    let page = match_page_html(state, jar, &match_id.to_string(), None, None, Some(ScoreFlash { error, form })).await?;
    Ok((StatusCode::UNPROCESSABLE_ENTITY, page).into_response())
}

/// POST /matchs/{id}/score — champs `g1`..`g7` : `A`, `B` ou vide (non jouée).
pub async fn submit(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<String>,
    Form(form): Form<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let user = require_user(&state, &jar, &uri).await?;
    let id = parse_id(&id)?;
    let mut games = vec![];
    for n in 1..=7 {
        match form.get(&format!("g{n}")).map(String::as_str).unwrap_or("") {
            "" => {}
            v => {
                let side = Side::parse(v).ok_or_else(|| AppError::status(StatusCode::BAD_REQUEST, "Vainqueur invalide"))?;
                games.push((n, side));
            }
        }
    }
    let r = submit_score(&state.db, id, user.id, &games, Timestamp::now()).await;
    finish(&state, &jar, id, form, r).await
}

/// POST /matchs/{id}/score/valider
pub async fn confirm(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<String>,
) -> Result<Response, AppError> {
    let user = require_user(&state, &jar, &uri).await?;
    let id = parse_id(&id)?;
    let r = confirm_score(&state.db, id, user.id, Timestamp::now()).await;
    finish(&state, &jar, id, HashMap::new(), r).await
}

/// POST /matchs/{id}/score/contester — champ `reason`.
pub async fn contest(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<String>,
    Form(form): Form<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let user = require_user(&state, &jar, &uri).await?;
    let id = parse_id(&id)?;
    let reason = form.get("reason").map(String::as_str).unwrap_or("");
    let r = contest_score(&state.db, id, user.id, reason, Timestamp::now()).await;
    finish(&state, &jar, id, form, r).await
}
