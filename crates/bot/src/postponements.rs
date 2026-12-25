//! Reports dans le fil du match (#89, SPEC §8) : bouton « Demander un report » du premier message, « Accepter » /
//! « Refuser » pour l'équipe adverse, et les messages des événements `postponement.requested`, `postponement.answered`,
//! `postponement.decided` et `match.deadline_applied`.
//!
//! Tout message du fil vient du gestionnaire d'événement, que l'action vienne du site ou du bot : le clic ne reçoit
//! qu'une réponse éphémère (jamais deux messages), et l'annonce survit à une panne Discord au moment du clic (rejouée
//! par la file). Rejeu : la demande a déjà son message (`postponements.discord_message_id`), les autres événements le
//! leur (`bot_events.discord_message_id`).

use std::sync::Arc;

use anyhow::bail;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use splat_core::Side;
use splat_core::postpone::POSTPONE_QUOTA;
use splat_db::bot_events::{BotEventRow, event_message, set_event_message};
use splat_db::postponements::{
    PostponementMessage, match_kind, postponement_messages, request_postponement, respond_to_postponement,
    set_postponement_message, team_postpone_ctx,
};
use splat_db::week_start::{MatchThread, match_thread};
use splat_db::{Db, Error, MatchKind, PostponementStatus};
use uuid::Uuid;

use crate::announcements::{Env, payload_id, register_all, staff_reason};
use crate::events::Registry;
use crate::interactions::{Action, Reply, sentence};
use crate::jobs::week_start::{day, zoned};
use crate::match_thread::refresh_first_message;
use crate::messages::{Button, ButtonStyle, Message, ThreadMessenger, neutralize, user_mention};

pub const REQUESTED: &str = "Demande de report envoyée : l'équipe adverse est prévenue dans le fil.";
pub const ANSWERED: &str = "Réponse enregistrée : elle arrive dans le fil.";
/// Même phrase que le site (`crates/web/src/match_postpone.rs`).
pub const NO_POSTPONE_KIND: &str = "Aucun report possible en playoffs, en tournoi ni en pré-saison.";

/// Refus métier → réponse éphémère ; panne → erreur (réponse générique, journalisée).
fn refusal(e: Error) -> anyhow::Result<Reply> {
    match e {
        Error::NotCaptain
        | Error::MatchNotFound
        | Error::MatchNotPostponable
        | Error::AlreadyInCatchup
        | Error::PostponeQuota
        | Error::PostponementNotFound
        | Error::PostponementWrongState => Ok(Reply::Ephemeral(sentence(&e))),
        e => Err(e.into()),
    }
}

/// Bouton « Demander un report » : `request_postponement`, réponse éphémère avec les reports restants de l'équipe.
pub async fn request(db: &Db, user: Uuid, match_id: Uuid, now: Timestamp) -> anyhow::Result<Reply> {
    let Some(t) = match_thread(db, match_id).await? else { return refusal(Error::MatchNotFound) };
    let side = splat_db::teams::captain_side(&mut *db.acquire().await?, user, t.team_a_id, t.team_b_id).await?;
    let Some(side) = side else { return refusal(Error::NotCaptain) };
    // Le service répondrait « quota atteint » : on donne la vraie raison.
    if matches!(match_kind(db, match_id).await?, Some(MatchKind::Playoff | MatchKind::Preseason)) {
        return Ok(Reply::Ephemeral(NO_POSTPONE_KIND.into()));
    }
    let text = match request_postponement(db, match_id, user, now).await {
        Ok(_) => REQUESTED.to_string(),
        Err(e @ Error::PostponeQuota) => sentence(&e),
        Err(e) => return refusal(e),
    };
    let team = if side == Side::A { t.team_a_id } else { t.team_b_id };
    let used = team_postpone_ctx(db, team).await?.used;
    let left = (POSTPONE_QUOTA - used).max(0);
    Ok(Reply::Ephemeral(format!("{text}\nReports restants pour ton équipe : {left} sur {POSTPONE_QUOTA}.")))
}

/// « Accepter » / « Refuser » : le message vient du gestionnaire de `postponement.answered`.
pub async fn respond(db: &Db, user: Uuid, postponement_id: Uuid, accept: bool) -> anyhow::Result<Reply> {
    match respond_to_postponement(db, postponement_id, user, accept).await {
        Ok(()) => Ok(Reply::Ephemeral(ANSWERED.into())),
        Err(e) => refusal(e),
    }
}

/// « **Équipe** demande un report du match. », boutons tant que l'équipe adverse n'a pas répondu.
pub fn request_message(p: &PostponementMessage) -> Message {
    let text = format!("**{}** demande un report du match.", neutralize(&p.team_name));
    let suffix = match p.status {
        PostponementStatus::PendingTeam => {
            let buttons = vec![
                Button {
                    custom_id: Action::AcceptPostponement(p.id).custom_id(),
                    label: "Accepter",
                    style: ButtonStyle::Success,
                },
                Button { custom_id: Action::RefusePostponement(p.id).custom_id(), label: "Refuser", style: ButtonStyle::Danger },
            ];
            return Message { buttons, ..Message::new(text) };
        }
        PostponementStatus::PendingStaff => "Accepté, en attente du staff.",
        PostponementStatus::Approved => "Validé.",
        PostponementStatus::Rejected => "Refusé.",
    };
    Message::new(format!("{text} {suffix}"))
}

/// Poste la demande dans le fil, avec la mention des capitaines adverses, et l'enregistre. Rien si elle a déjà son
/// message (rejeu) ou si le match n'a pas de fil.
async fn post_request<G: ThreadMessenger>(db: &Db, gw: &G, match_id: Uuid, postponement_id: Uuid) -> anyhow::Result<()> {
    let Some(p) = postponement_messages(db, match_id).await?.into_iter().find(|p| p.id == postponement_id) else {
        return Ok(());
    };
    if p.discord_message_id.is_some() {
        return Ok(());
    }
    let Some(t) = match_thread(db, p.match_id).await? else { return Ok(()) };
    let Some(thread) = &t.thread_id else { return Ok(()) };
    let mut msg = request_message(&p);
    if p.status == PostponementStatus::PendingTeam {
        let other = if p.season_team_id == t.team_a_id { t.team_b_id } else { t.team_a_id };
        let captains = splat_db::notices::team_target(db, other).await?.captains;
        let mentions: Vec<String> = captains.iter().filter_map(|c| user_mention(c)).collect();
        if !mentions.is_empty() {
            msg.content = format!("{}\n{} : acceptez-vous ?", msg.content, mentions.join(" "));
            msg.users = captains.into_iter().filter(|c| user_mention(c).is_some()).collect();
        }
    }
    let id = gw.post_message(thread, &msg).await?;
    set_postponement_message(db, postponement_id, &id).await?;
    Ok(())
}

/// Retire les boutons des demandes traitées (réponse, décision, ou rejetées au passage en rattrapage). Au mieux :
/// un message supprimé à la main est journalisé.
async fn update_requests<G: ThreadMessenger>(db: &Db, gw: &G, t: &MatchThread, thread: &str) -> anyhow::Result<()> {
    for p in postponement_messages(db, t.match_id).await? {
        let Some(message) = &p.discord_message_id else { continue };
        if p.status == PostponementStatus::PendingTeam {
            continue;
        }
        if let Err(e) = gw.edit_message(thread, message, &request_message(&p)).await {
            tracing::warn!("message du report {} non modifié : {e:#}", p.id);
        }
    }
    Ok(())
}

/// Poste `text` dans le fil une seule fois pour cet événement (garde : `bot_events.discord_message_id`). Un crash entre
/// l'envoi et l'enregistrement peut le doubler (au moins une fois, comme les autres gestionnaires).
async fn post_once<G: ThreadMessenger>(db: &Db, gw: &G, ev: &BotEventRow, thread: &str, text: String) -> anyhow::Result<()> {
    if event_message(db, ev.id).await?.is_some() {
        return Ok(());
    }
    let id = gw.post_message(thread, &Message::new(text)).await?;
    set_event_message(db, ev.id, &id).await?;
    Ok(())
}

/// « du lundi 11 janvier au dimanche 17 janvier » : semaine actuelle du match.
fn dates(t: &MatchThread) -> String {
    let tz = TimeZone::get(&t.timezone).unwrap_or(TimeZone::UTC);
    format!("du {} au {}", day(&zoned(t.week_starts_at, &tz)), day(&zoned(t.week_ends_at, &tz)))
}

/// Message de l'événement dans le fil, boutons des demandes traitées retirés, premier message remis à jour.
async fn announce<G: ThreadMessenger>(
    db: &Db,
    gw: &G,
    ev: &BotEventRow,
    text: impl FnOnce(&MatchThread) -> anyhow::Result<String>,
) -> anyhow::Result<()> {
    let match_id = payload_id(ev, "match_id")?;
    let Some(t) = match_thread(db, match_id).await? else { return Ok(()) };
    let Some(thread) = &t.thread_id else { return Ok(()) };
    post_once(db, gw, ev, thread, text(&t)?).await?;
    update_requests(db, gw, &t, thread).await?;
    if let Err(e) = refresh_first_message(db, gw, match_id).await {
        tracing::warn!("premier message du fil {thread} non modifié : {e:#}");
    }
    Ok(())
}

fn flag(ev: &BotEventRow, key: &str) -> bool {
    ev.payload.get(key).and_then(|v| v.as_bool()) == Some(true)
}

/// `postponement.requested` `{match_id, postponement_id}`.
pub async fn handle_requested<M: ThreadMessenger>(env: &Env<M>, ev: &BotEventRow) -> anyhow::Result<()> {
    post_request(&env.db, &env.discord, payload_id(ev, "match_id")?, payload_id(ev, "postponement_id")?).await
}

/// `postponement.answered` `{match_id, postponement_id, accepted}`.
pub async fn handle_answered<M: ThreadMessenger>(env: &Env<M>, ev: &BotEventRow) -> anyhow::Result<()> {
    let text = if flag(ev, "accepted") {
        "Report accepté par l'équipe adverse, en attente du staff."
    } else {
        "Report refusé par l'équipe adverse."
    };
    announce(&env.db, &env.discord, ev, |_| Ok(text.into())).await
}

/// `postponement.decided` `{match_id, postponement_id, approved, superseded?}` ; `postponement_id` nul : report décidé par le staff.
pub async fn handle_decided<M: ThreadMessenger>(env: &Env<M>, ev: &BotEventRow) -> anyhow::Result<()> {
    let by_staff = ev.payload.get("postponement_id").is_none_or(|v| v.is_null());
    let (approved, superseded) = (flag(ev, "approved"), flag(ev, "superseded"));
    announce(&env.db, &env.discord, ev, |t| {
        Ok(match (approved, by_staff) {
            _ if superseded => "Report sans objet (match déjà déplacé ou terminé).".into(),
            (true, false) => format!("Report validé : match en semaine de rattrapage {}.", dates(t)),
            (true, true) => format!("Report décidé par le staff : match en semaine de rattrapage {}.", dates(t)),
            (false, _) => "Report refusé par le staff.".into(),
        })
    })
    .await
}

/// `match.deadline_applied` `{match_id, outcome, loser?, reason?}` : issue de `resolve_deadline`.
pub async fn handle_deadline_applied<M: ThreadMessenger>(env: &Env<M>, ev: &BotEventRow) -> anyhow::Result<()> {
    let field = |k: &str| ev.payload.get(k).and_then(|v| v.as_str());
    let loser = match (field("outcome"), field("loser")) {
        (Some("forfeit"), Some(side)) => {
            let Some(n) = splat_db::notices::match_notice(&env.db, payload_id(ev, "match_id")?).await? else { return Ok(()) };
            Some(if side == "A" { n.team_a } else { n.team_b })
        }
        _ => None,
    };
    announce(&env.db, &env.discord, ev, |t| {
        Ok(match (field("outcome"), loser) {
            (Some("auto_postpone"), _) => {
                format!(
                    "Échéance : report automatique, compté pour les deux équipes. Match en semaine de rattrapage {}.",
                    dates(t)
                )
            }
            (Some("forfeit"), Some(loser)) => format!("Échéance : forfait de **{}**.", neutralize(&loser)),
            (Some("staff_decision"), _) => format!("Échéance : décision du staff ({}).", staff_reason(field("reason"))),
            _ => bail!("issue d'échéance illisible : {}", ev.payload),
        })
    })
    .await
}

pub fn register<M: ThreadMessenger + 'static>(registry: &mut Registry, env: Arc<Env<M>>) {
    register_all!(registry, env,
        "postponement.requested" => handle_requested,
        "postponement.answered" => handle_answered,
        "postponement.decided" => handle_decided,
        "match.deadline_applied" => handle_deadline_applied,
    );
}
