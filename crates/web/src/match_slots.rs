//! Section « Planification » de la page de match : créneaux proposés, acceptés, retirés, heure fixée par le staff.
//! Saisie et affichage dans le fuseau de l'organisation (`<input type="datetime-local">`, sans JavaScript).

use axum::Form;
use axum::extract::{OriginalUri, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum_extra::extract::CookieJar;
use jiff::Timestamp;
use jiff::civil::DateTime;
use jiff::tz::TimeZone;
use serde::Deserialize;
use splat_core::Side;
use splat_db::bot_events::Origin;
use splat_db::public::MatchPage;
use splat_db::slots::{SlotView, accept_slot, match_slots, propose_slot, staff_set_schedule, withdraw_slot};
use splat_db::teams::captain_side;
use splat_db::{Error, MatchStatus, SeasonKind, SlotStatus};
use uuid::Uuid;

use crate::auth::{Role, User, current_organization, require_role, require_user};
use crate::public::{fmt_date, fmt_datetime, match_page_html};
use crate::{AppError, AppState};

/// Erreur métier à afficher à côté du formulaire, avec la saisie à reproposer.
pub struct Flash {
    pub error: String,
    pub value: String,
}

pub struct SlotLine {
    pub(crate) id: Uuid,
    pub(crate) author: String,
    pub(crate) team: String,
    pub(crate) when: String,
    pub(crate) status: &'static str,
    pub(crate) can_withdraw: bool,
    pub(crate) can_accept: bool,
}

/// Données du gabarit `match/slots.html`, inclus par la page du match.
pub struct SlotsSection {
    pub(crate) match_id: Uuid,
    pub(crate) slots: Vec<SlotLine>,
    pub(crate) can_propose: bool,
    pub(crate) can_set: bool,
    /// Match libre : jouable jusqu'à la fin de la pré-saison.
    pub(crate) free: bool,
    /// Tournoi : heure fixée d'office, les matchs s'enchaînent.
    pub(crate) tournament: bool,
    /// Tournoi, match à jouer mais pas encore commencé : heure de début.
    pub(crate) starts: Option<String>,
    pub(crate) week: String,
    pub(crate) min: String,
    pub(crate) max: String,
    pub(crate) error: String,
    pub(crate) value: String,
}

/// Saisie `datetime-local` (`2027-01-11T21:00`, secondes tolérées) lue dans le fuseau de l'organisation.
/// Heure inexistante (saut de printemps) : décalée après le saut ; heure répétée (automne) : la première.
pub fn local_to_timestamp(input: &str, tz: &TimeZone) -> Option<Timestamp> {
    let input = input.trim();
    // Une date seule se lirait comme minuit : on exige l'heure.
    let dt: DateTime = input.contains('T').then(|| input.parse().ok()).flatten()?;
    Some(dt.to_zoned_datetime(tz.clone()).ok()?.timestamp())
}

/// Valeur d'un `<input type="datetime-local">` pour cet instant.
pub(crate) fn input_value(t: Timestamp, tz: &TimeZone) -> String {
    let z = t.to_zoned_datetime(tz.clone());
    format!("{:04}-{:02}-{:02}T{:02}:{:02}", z.year(), z.month(), z.day(), z.hour(), z.minute())
}

fn status_label(s: SlotStatus) -> &'static str {
    match s {
        SlotStatus::Open => "ouvert",
        SlotStatus::Accepted => "accepté",
        SlotStatus::Withdrawn => "retiré",
    }
}

/// `None` hors capitaines des deux équipes et staff (dont les visiteurs non connectés).
pub async fn section(
    state: &AppState,
    user: Option<&User>,
    m: &MatchPage,
    tz: &TimeZone,
    flash: Option<Flash>,
) -> Result<Option<SlotsSection>, AppError> {
    let Some(user) = user else { return Ok(None) };
    let side = {
        let mut conn = state.db.acquire().await?;
        captain_side(&mut conn, user.id, m.team_a.season_team_id, m.team_b.season_team_id).await?
    };
    let staff = user.roles.staff;
    if side.is_none() && !staff {
        return Ok(None);
    }
    let tournament = m.season.kind == SeasonKind::Tournament;
    // Tournoi : ni créneau ni report, rien à dire d'un match terminé.
    if tournament && !matches!(m.status, MatchStatus::Unscheduled | MatchStatus::Scheduled | MatchStatus::InProgress) {
        return Ok(None);
    }
    let my_team = side.map(|s| if s == Side::A { m.team_a.team_id } else { m.team_b.team_id });
    let unscheduled = m.status == MatchStatus::Unscheduled;
    let slots = match_slots(&state.db, m.id)
        .await?
        .into_iter()
        .map(|s: SlotView| {
            let open = unscheduled && s.status == SlotStatus::Open;
            SlotLine {
                id: s.id,
                author: s.proposer_name,
                team: s.team_name.unwrap_or_default(),
                when: fmt_datetime(&s.starts_at, tz),
                status: status_label(s.status),
                can_withdraw: open && s.proposed_by == user.id,
                can_accept: open && my_team.is_some() && s.proposed_by != user.id && s.team_id != my_team,
            }
        })
        .collect();
    let (start, end) = (m.week.starts_at.to_jiff(), m.deadline.to_jiff());
    let (error, value) = flash.map(|f| (f.error, f.value)).unwrap_or_default();
    Ok(Some(SlotsSection {
        match_id: m.id,
        slots,
        can_propose: side.is_some() && unscheduled,
        can_set: staff && matches!(m.status, MatchStatus::Unscheduled | MatchStatus::Scheduled),
        free: m.free,
        tournament,
        starts: m.scheduled_at.as_ref().filter(|t| t.to_jiff() > Timestamp::now()).map(|t| fmt_datetime(t, tz)),
        week: format!("du {} au {}", fmt_date(&m.week.starts_at, tz), fmt_date(&m.deadline, tz)),
        min: input_value(start, tz),
        max: input_value(end, tz),
        error,
        value,
    }))
}

#[derive(Deserialize)]
pub struct SlotForm {
    #[serde(default)]
    starts_at: String,
}

async fn timezone(state: &AppState) -> Result<TimeZone, AppError> {
    Ok(TimeZone::get(&current_organization(state).await?.timezone).unwrap_or(TimeZone::UTC))
}

fn parse_id(id: &str, what: &str) -> Result<Uuid, AppError> {
    id.parse().map_err(|_| AppError::status(StatusCode::NOT_FOUND, format!("{what} introuvable")))
}

/// Succès : redirection vers la page du match. Refus d'autorisation : 403. Autre erreur métier : 422 avec la
/// page du match et le message à côté du formulaire.
async fn finish(
    state: &AppState,
    jar: &CookieJar,
    match_id: Uuid,
    value: String,
    r: Result<(), Error>,
) -> Result<Response, AppError> {
    match r {
        Ok(()) => Ok(Redirect::to(&format!("/matchs/{match_id}")).into_response()),
        Err(e @ (Error::NotCaptain | Error::NotSlotAuthor | Error::NotOpponentCaptain)) => {
            Err(AppError::status(StatusCode::FORBIDDEN, e.to_string()))
        }
        Err(Error::MatchNotFound) => Err(AppError::status(StatusCode::NOT_FOUND, "Match introuvable")),
        Err(
            e @ (Error::SlotOutOfWeek
            | Error::SlotAfterPreseason
            | Error::SlotNotFound
            | Error::SlotNotOpen
            | Error::MatchNotSchedulable),
        ) => flash(state, jar, match_id, e.to_string(), value).await,
        Err(e) => Err(e.into()),
    }
}

async fn flash(state: &AppState, jar: &CookieJar, match_id: Uuid, error: String, value: String) -> Result<Response, AppError> {
    let page = match_page_html(state, jar, &match_id.to_string(), Some(Flash { error, value }), None, None).await?;
    Ok((StatusCode::UNPROCESSABLE_ENTITY, page).into_response())
}

/// POST /matchs/{id}/creneaux
pub async fn propose(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<String>,
    Form(f): Form<SlotForm>,
) -> Result<Response, AppError> {
    let user = require_user(&state, &jar, &uri).await?;
    let id = parse_id(&id, "Match")?;
    let Some(t) = local_to_timestamp(&f.starts_at, &timezone(&state).await?) else {
        return flash(&state, &jar, id, "Date et heure invalides.".into(), f.starts_at).await;
    };
    let r = propose_slot(&state.db, id, user.id, t, Timestamp::now(), Origin::Site).await.map(drop);
    finish(&state, &jar, id, f.starts_at, r).await
}

/// POST /matchs/{id}/creneaux/{slot}/accepter
pub async fn accept(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path((id, slot)): Path<(String, String)>,
) -> Result<Response, AppError> {
    let user = require_user(&state, &jar, &uri).await?;
    let (id, slot) = (parse_id(&id, "Match")?, parse_id(&slot, "Créneau")?);
    let r = accept_slot(&state.db, slot, user.id, Timestamp::now(), Origin::Site).await;
    finish(&state, &jar, id, String::new(), r).await
}

/// POST /matchs/{id}/creneaux/{slot}/retirer
pub async fn withdraw(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path((id, slot)): Path<(String, String)>,
) -> Result<Response, AppError> {
    let user = require_user(&state, &jar, &uri).await?;
    let (id, slot) = (parse_id(&id, "Match")?, parse_id(&slot, "Créneau")?);
    let r = withdraw_slot(&state.db, slot, user.id).await;
    finish(&state, &jar, id, String::new(), r).await
}

/// POST /matchs/{id}/creneaux/fixer (staff)
pub async fn set(
    State(state): State<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<String>,
    Form(f): Form<SlotForm>,
) -> Result<Response, AppError> {
    let user = require_role(&state, &jar, &uri, Role::Staff).await?;
    let id = parse_id(&id, "Match")?;
    let Some(t) = local_to_timestamp(&f.starts_at, &timezone(&state).await?) else {
        return flash(&state, &jar, id, "Date et heure invalides.".into(), f.starts_at).await;
    };
    let r = staff_set_schedule(&state.db, id, t, user.id).await;
    finish(&state, &jar, id, f.starts_at, r).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paris(s: &str) -> String {
        local_to_timestamp(s, &TimeZone::get("Europe/Paris").unwrap()).unwrap().to_string()
    }

    #[test]
    fn heure_d_hiver_et_d_ete() {
        assert_eq!(paris("2027-01-11T21:00"), "2027-01-11T20:00:00Z");
        assert_eq!(paris("2027-07-12T21:00"), "2027-07-12T19:00:00Z");
        assert_eq!(paris("2027-01-11T21:00:30"), "2027-01-11T20:00:30Z");
    }

    #[test]
    fn dernier_dimanche_de_mars_heure_inexistante_decalee() {
        // 2027-03-28 : 02:00 -> 03:00, donc 02:30 n'existe pas ; 01:30 est encore CET, 03:30 est CEST.
        assert_eq!(paris("2027-03-28T01:30"), "2027-03-28T00:30:00Z");
        assert_eq!(paris("2027-03-28T02:30"), "2027-03-28T01:30:00Z");
        assert_eq!(paris("2027-03-28T03:30"), "2027-03-28T01:30:00Z");
    }

    #[test]
    fn dernier_dimanche_d_octobre_heure_repetee_la_premiere() {
        // 2027-10-31 : 03:00 -> 02:00, donc 02:30 existe deux fois ; on prend la première (CEST).
        assert_eq!(paris("2027-10-31T02:30"), "2027-10-31T00:30:00Z");
        assert_eq!(paris("2027-10-31T03:30"), "2027-10-31T02:30:00Z");
    }

    #[test]
    fn saisie_invalide() {
        let tz = TimeZone::UTC;
        for s in ["", "demain", "2027-13-01T10:00", "2027-01-11"] {
            assert!(local_to_timestamp(s, &tz).is_none(), "{s}");
        }
    }
}
