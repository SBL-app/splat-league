//! Section « Matchs libres » de la page de gestion d'équipe (SPEC §16, #226) : défier, annuler, accepter, refuser.

use axum::Form;
use axum::extract::{OriginalUri, Path, State};
use axum::response::Response;
use axum_extra::extract::CookieJar;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde::Deserialize;
use splat_db::MatchStatus;
use splat_db::preseason_challenges::{
    Opponent, PendingChallenge, accept_challenge, cancel_challenge, challenge_involves, create_challenge, decline_challenge,
    team_challenges,
};
use uuid::Uuid;

use crate::admin::parent;
use crate::auth::require_user;
use crate::public::{fmt_date, fmt_datetime};
use crate::team::{act, manage_path, uuid};
use crate::{AppError, AppState};

pub(crate) struct FreeMatchRow {
    pub id: Uuid,
    pub opponent: String,
    pub status: MatchStatus,
    pub when: String,
}

/// Données du gabarit `team/challenges.html`, inclus par la page de gestion d'équipe.
pub(crate) struct ChallengesSection {
    pub deadline: String,
    pub maps_ready: bool,
    pub roster_ok: bool,
    pub pending: Vec<PendingChallenge>,
    pub matches: Vec<FreeMatchRow>,
    pub opponents: Vec<Opponent>,
}

/// `None` hors pré-saison.
pub(crate) async fn section(
    state: &AppState,
    season_team_id: Uuid,
    now: Timestamp,
    tz: &TimeZone,
) -> Result<Option<ChallengesSection>, AppError> {
    Ok(team_challenges(&state.db, season_team_id, now).await?.map(|c| ChallengesSection {
        deadline: fmt_date(&c.ends_at, tz),
        maps_ready: c.maps_ready,
        roster_ok: c.roster_ok,
        pending: c.pending,
        matches: c
            .matches
            .into_iter()
            .map(|m| FreeMatchRow {
                id: m.id,
                opponent: m.opponent,
                status: m.status,
                when: m.scheduled_at.map_or_else(|| "–".into(), |t| fmt_datetime(&t, tz)),
            })
            .collect(),
        opponents: c.opponents,
    }))
}

fn section_path(id: Uuid) -> String {
    format!("{}#matchs-libres", manage_path(id))
}

#[derive(Deserialize)]
pub struct ChallengeForm {
    opponent: Uuid,
}

/// POST /mon-equipe/inscription/{id}/defis
pub async fn create(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<String>,
    Form(f): Form<ChallengeForm>,
) -> Result<Response, AppError> {
    let user = require_user(&state, &jar, &parent(&uri, 3)).await?;
    let id = uuid(&id)?;
    let res = create_challenge(&state.db, id, f.opponent, user.id, Timestamp::now()).await.map(drop);
    act(&state, user, id, res, Some(section_path(id))).await
}

/// POST /mon-equipe/inscription/{id}/defis/{challenge_id}/{action} : `accepter`, `refuser` ou `annuler`. 404 si
/// `{id}` n'est pas une des deux équipes du défi ; le service vérifie que l'utilisateur est capitaine de l'équipe concernée par le défi.
pub async fn decide(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path((id, challenge, action)): Path<(String, String, String)>,
) -> Result<Response, AppError> {
    let user = require_user(&state, &jar, &parent(&uri, 3)).await?;
    let (id, challenge, now) = (uuid(&id)?, uuid(&challenge)?, Timestamp::now());
    if !challenge_involves(&state.db, challenge, id).await? {
        return Err(AppError::status(axum::http::StatusCode::NOT_FOUND, "Défi introuvable"));
    }
    let (res, done) = match action.as_str() {
        "accepter" => match accept_challenge(&state.db, challenge, user.id, now).await {
            Ok(m) => (Ok(()), format!("/matchs/{m}")),
            Err(e) => (Err(e), String::new()),
        },
        "refuser" => (decline_challenge(&state.db, challenge, user.id, now).await, section_path(id)),
        "annuler" => (cancel_challenge(&state.db, challenge, user.id, now).await, section_path(id)),
        _ => return Err(AppError::status(axum::http::StatusCode::NOT_FOUND, "Page introuvable")),
    };
    act(&state, user, id, res, Some(done)).await
}
