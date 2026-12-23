//! Planification dans le fil du match (#87, SPEC §7) : « Proposer un créneau » → modale, « Accepter », « Retirer », et
//! les gestionnaires des événements du site (`slot.proposed`, `slot.accepted`, `match.scheduled_by_staff`).
//!
//! Une proposition faite depuis le bot est postée tout de suite dans le fil ; son événement porte `origin: "bot"` et son
//! gestionnaire ne fait rien. Venue du site (`origin: "site"`), le gestionnaire poste le même message.
//! L'heure fixée (`slot.accepted`, `match.scheduled_by_staff`) est toujours annoncée par le gestionnaire d'événement,
//! quelle que soit l'origine : l'annonce survit à une panne Discord au moment du clic (rejouée par la file).

use std::collections::HashMap;
use std::sync::Arc;

use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use splat_db::bot_events::{BotEventRow, Origin};
use splat_db::slots::{SlotView, accept_slot, match_slots, propose_slot, set_slot_message, slot_match_id, withdraw_slot};
use splat_db::week_start::{MatchThread, match_thread, set_schedule_message};
use splat_db::{Db, Error, MatchStatus, SlotStatus};
use uuid::Uuid;

use crate::announcements::{Env, payload_id, register_all};
use crate::events::Registry;
use crate::interactions::{Action, Modal, ModalField, Reply, sentence};
use crate::jobs::week_start::{at, zoned};
use crate::match_thread::refresh_first_message;
use crate::messages::{Button, ButtonStyle, Message, ThreadMessenger, neutralize};

pub const DATE_FIELD: &str = "date";
pub const TIME_FIELD: &str = "heure";
pub const ACCEPTED: &str = "Créneau accepté : l'heure du match est fixée, l'annonce arrive dans le fil.";
pub const INVALID_SLOT: &str = "Date ou heure invalide : date au format JJ/MM, heure au format 21h, 21h30 ou 21:00.";

fn digits(s: &str, max_len: usize) -> Option<i8> {
    (!s.is_empty() && s.len() <= max_len && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok()).flatten()
}

/// `21h`, `21h30`, `21H30`, `21:00` → (heure, minute).
fn parse_time(s: &str) -> Option<(i8, i8)> {
    let s = s.trim().to_lowercase();
    let (h, m) = match s.split_once('h') {
        Some((h, "")) => (h, "00"),
        Some(hm) => hm,
        None => s.split_once(':')?,
    };
    let (h, m) = (digits(h, 2)?, digits(m, 2).filter(|_| m.len() == 2)?);
    (h < 24 && m < 60).then_some((h, m))
}

/// `JJ/MM` (zéros facultatifs) → (jour, mois).
fn parse_date(s: &str) -> Option<(i8, i8)> {
    let (d, m) = s.trim().split_once('/')?;
    Some((digits(d, 2)?, digits(m, 2)?))
}

/// Date `JJ/MM` et heure lues dans le fuseau de l'organisation ; l'année est celle qui place la date au plus près
/// du début de la semaine (une semaine à cheval sur deux années accepte `30/12` comme `02/01`). Heure inexistante
/// (saut de printemps) : décalée après le saut ; heure répétée (automne) : la première, comme sur le site.
pub fn parse_slot(date: &str, time: &str, tz: &TimeZone, week_start: Timestamp) -> Option<Timestamp> {
    let (day, month) = parse_date(date)?;
    let (hour, minute) = parse_time(time)?;
    let year = week_start.to_zoned_datetime(tz.clone()).year();
    [year, year + 1]
        .into_iter()
        .filter_map(|y| Date::new(y, month, day).ok()?.at(hour, minute, 0, 0).to_zoned_datetime(tz.clone()).ok())
        .map(|z| z.timestamp())
        .min_by_key(|t| (t.as_second() - week_start.as_second()).abs())
}

fn timezone(t: &MatchThread) -> TimeZone {
    TimeZone::get(&t.timezone).unwrap_or(TimeZone::UTC)
}

/// Refus métier → réponse éphémère ; panne → erreur (réponse générique, journalisée).
fn refusal(e: Error) -> anyhow::Result<Reply> {
    match e {
        Error::NotCaptain
        | Error::NotOpponentCaptain
        | Error::NotSlotAuthor
        | Error::MatchNotFound
        | Error::MatchNotSchedulable
        | Error::SlotOutOfWeek
        | Error::SlotAfterPreseason
        | Error::SlotNotFound
        | Error::SlotNotOpen => Ok(Reply::Ephemeral(sentence(&e))),
        e => Err(e.into()),
    }
}

/// Bouton « Proposer un créneau » : la modale, pour un capitaine d'un match encore à planifier.
pub async fn propose_button(db: &Db, user: Uuid, match_id: Uuid) -> anyhow::Result<Reply> {
    let Some(t) = match_thread(db, match_id).await? else { return refusal(Error::MatchNotFound) };
    if t.status != MatchStatus::Unscheduled {
        return refusal(Error::MatchNotSchedulable);
    }
    let side = splat_db::teams::captain_side(&mut *db.acquire().await?, user, t.team_a_id, t.team_b_id).await?;
    if side.is_none() {
        return refusal(Error::NotCaptain);
    }
    Ok(Reply::Modal(Modal {
        custom_id: Action::SlotModal(match_id).custom_id(),
        title: "Proposer un créneau",
        fields: vec![
            ModalField { custom_id: DATE_FIELD, label: "Date (JJ/MM)", placeholder: "14/01" },
            ModalField { custom_id: TIME_FIELD, label: "Heure", placeholder: "21h30" },
        ],
    }))
}

/// Modale validée : `propose_slot`, puis le message du créneau dans le fil.
pub async fn propose_submit<G: ThreadMessenger>(
    db: &Db,
    gw: &G,
    user: Uuid,
    match_id: Uuid,
    fields: &HashMap<String, String>,
    now: Timestamp,
) -> anyhow::Result<Reply> {
    let Some(t) = match_thread(db, match_id).await? else { return refusal(Error::MatchNotFound) };
    let field = |k: &str| fields.get(k).map_or("", String::as_str);
    let Some(starts_at) = parse_slot(field(DATE_FIELD), field(TIME_FIELD), &timezone(&t), t.week_starts_at.to_jiff()) else {
        return Ok(Reply::Ephemeral(INVALID_SLOT.into()));
    };
    let slot = match propose_slot(db, match_id, user, starts_at, now, Origin::Bot).await {
        Ok(slot) => slot,
        Err(e) => return refusal(e),
    };
    post_slot(db, gw, match_id, slot).await?;
    Ok(Reply::Done)
}

/// L'annonce « Match fixé » vient du gestionnaire de `slot.accepted` (voir l'en-tête du module).
pub async fn accept(db: &Db, user: Uuid, slot: Uuid, now: Timestamp) -> anyhow::Result<Reply> {
    match accept_slot(db, slot, user, now, Origin::Bot).await {
        Ok(()) => Ok(Reply::Ephemeral(ACCEPTED.into())),
        Err(e) => refusal(e),
    }
}

pub async fn withdraw<G: ThreadMessenger>(db: &Db, gw: &G, user: Uuid, slot: Uuid) -> anyhow::Result<Reply> {
    if let Err(e) = withdraw_slot(db, slot, user).await {
        return refusal(e);
    }
    if let Some(m) = slot_match_id(db, slot).await? {
        update_slot_messages(db, gw, m, |s| s.id == slot).await?;
    }
    Ok(Reply::Done)
}

/// « **Équipe** propose le mercredi 6 janvier à 21h00. », boutons tant que le créneau est ouvert.
pub fn slot_message(s: &SlotView, tz: &TimeZone) -> Message {
    let who = neutralize(s.team_name.as_deref().unwrap_or(&s.proposer_name));
    let text = format!("**{who}** propose le {}.", at(&zoned(s.starts_at, tz)));
    let (content, buttons) = match s.status {
        SlotStatus::Open => (
            text,
            vec![
                Button { custom_id: Action::AcceptSlot(s.id).custom_id(), label: "Accepter", style: ButtonStyle::Success },
                Button { custom_id: Action::WithdrawSlot(s.id).custom_id(), label: "Retirer", style: ButtonStyle::Secondary },
            ],
        ),
        SlotStatus::Accepted => (format!("{text} Accepté."), vec![]),
        SlotStatus::Withdrawn => (format!("~~{text}~~ Retiré."), vec![]),
    };
    Message { buttons, ..Message::new(content) }
}

/// Poste le message d'un créneau dans le fil et l'enregistre ; rien si le créneau a déjà son message (rejeu) ou si le
/// match n'a pas encore de fil.
pub async fn post_slot<G: ThreadMessenger>(db: &Db, gw: &G, match_id: Uuid, slot: Uuid) -> anyhow::Result<()> {
    let Some(t) = match_thread(db, match_id).await? else { return Ok(()) };
    let Some(thread) = &t.thread_id else { return Ok(()) };
    let Some(s) = match_slots(db, match_id).await?.into_iter().find(|s| s.id == slot) else { return Ok(()) };
    if s.discord_message_id.is_some() {
        return Ok(());
    }
    let id = gw.post_message(thread, &slot_message(&s, &timezone(&t))).await?;
    set_slot_message(db, slot, &id).await?;
    Ok(())
}

/// Réécrit les messages des créneaux retenus par `which` d'après leur état. Un message supprimé à la main ne bloque
/// pas les autres (journalisé).
async fn update_slot_messages<G: ThreadMessenger>(
    db: &Db,
    gw: &G,
    match_id: Uuid,
    which: impl Fn(&SlotView) -> bool,
) -> anyhow::Result<()> {
    let Some(t) = match_thread(db, match_id).await? else { return Ok(()) };
    let Some(thread) = &t.thread_id else { return Ok(()) };
    let tz = timezone(&t);
    for s in match_slots(db, match_id).await?.into_iter().filter(|s| which(s)) {
        let Some(message) = &s.discord_message_id else { continue };
        if let Err(e) = gw.edit_message(thread, message, &slot_message(&s, &tz)).await {
            tracing::warn!("message du créneau {} non modifié : {e:#}", s.id);
        }
    }
    Ok(())
}

/// Heure fixée : « Match fixé au … » épinglé (l'ancien désépinglé), boutons des créneaux retirés, premier message mis à
/// jour. Rien si cette heure est déjà annoncée (rejeu) ; une nouvelle heure (staff) est réannoncée. Épinglage et
/// modifications sont au mieux (journalisés) : seul l'envoi du message fait échouer. Un crash entre l'envoi et
/// l'enregistrement peut doubler l'annonce (livraison au moins une fois, comme les autres gestionnaires).
pub async fn announce_schedule<G: ThreadMessenger>(db: &Db, gw: &G, match_id: Uuid) -> anyhow::Result<()> {
    let Some(t) = match_thread(db, match_id).await? else { return Ok(()) };
    let (Some(thread), Some(scheduled)) = (&t.thread_id, t.scheduled_at) else { return Ok(()) };
    if t.schedule_announced_for.map(|a| a.to_jiff()) == Some(scheduled.to_jiff()) {
        return Ok(());
    }
    let text = format!("Match fixé au {}.", at(&zoned(scheduled, &timezone(&t))));
    let id = gw.post_message(thread, &Message::new(text)).await?;
    set_schedule_message(db, match_id, &id, scheduled).await?;
    if let Err(e) = gw.pin_message(thread, &id).await {
        tracing::warn!("message {id} non épinglé (permission « Épingler des messages » ?) : {e:#}");
    }
    if let Some(old) = &t.schedule_message_id
        && let Err(e) = gw.unpin_message(thread, old).await
    {
        tracing::warn!("ancien message {old} non désépinglé : {e:#}");
    }
    update_slot_messages(db, gw, match_id, |s| s.status != SlotStatus::Open).await?;
    if let Err(e) = refresh_first_message(db, gw, match_id).await {
        tracing::warn!("premier message du fil {thread} non modifié : {e:#}");
    }
    Ok(())
}

fn from_bot(ev: &BotEventRow) -> bool {
    ev.payload.get("origin").and_then(|v| v.as_str()) == Some(Origin::Bot.as_str())
}

/// `slot.proposed` `{match_id, slot_id, origin}`.
pub async fn handle_slot_proposed<M: ThreadMessenger>(env: &Env<M>, ev: &BotEventRow) -> anyhow::Result<()> {
    if from_bot(ev) {
        return Ok(());
    }
    post_slot(&env.db, &env.discord, payload_id(ev, "match_id")?, payload_id(ev, "slot_id")?).await
}

/// `slot.accepted` `{match_id, slot_id, origin}` : annoncé quelle que soit l'origine.
pub async fn handle_slot_accepted<M: ThreadMessenger>(env: &Env<M>, ev: &BotEventRow) -> anyhow::Result<()> {
    announce_schedule(&env.db, &env.discord, payload_id(ev, "match_id")?).await
}

/// `match.scheduled_by_staff` `{match_id}` : toujours depuis le site.
pub async fn handle_scheduled_by_staff<M: ThreadMessenger>(env: &Env<M>, ev: &BotEventRow) -> anyhow::Result<()> {
    announce_schedule(&env.db, &env.discord, payload_id(ev, "match_id")?).await
}

pub fn register<M: ThreadMessenger + 'static>(registry: &mut Registry, env: Arc<Env<M>>) {
    register_all!(registry, env,
        "slot.proposed" => handle_slot_proposed,
        "slot.accepted" => handle_slot_accepted,
        "match.scheduled_by_staff" => handle_scheduled_by_staff,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paris() -> TimeZone {
        TimeZone::get("Europe/Paris").unwrap()
    }

    fn slot(date: &str, time: &str, week_start: &str) -> Option<String> {
        parse_slot(date, time, &paris(), week_start.parse().unwrap()).map(|t| t.to_string())
    }

    const JANVIER: &str = "2027-01-03T23:00:00Z";

    #[test]
    fn formats_d_heure() {
        for t in ["21h", "21h00", "21H00", "21:00", " 21h "] {
            assert_eq!(slot("06/01", t, JANVIER).as_deref(), Some("2027-01-06T20:00:00Z"), "{t}");
        }
        assert_eq!(slot("6/1", "9h05", JANVIER).as_deref(), Some("2027-01-06T08:05:00Z"));
        for t in ["", "21", "24h", "21h60", "21h5", "21:", "2100", "-1h", "21h30m", "+1h"] {
            assert_eq!(slot("06/01", t, JANVIER), None, "{t}");
        }
    }

    #[test]
    fn dates_invalides() {
        for d in ["", "31/02", "00/01", "06/13", "06-01", "06/01/2027", "a/b", "123/1"] {
            assert_eq!(slot(d, "21h", JANVIER), None, "{d}");
        }
        // 29 février : seulement les années bissextiles ; en 2027, c'est celui de 2028 (refusé ensuite, hors semaine).
        assert_eq!(slot("29/02", "21h", "2028-02-27T23:00:00Z").as_deref(), Some("2028-02-29T20:00:00Z"));
        assert_eq!(slot("29/02", "21h", "2027-02-21T23:00:00Z").as_deref(), Some("2028-02-29T20:00:00Z"));
    }

    #[test]
    fn annee_deduite_de_la_semaine() {
        // Semaine du lundi 27 décembre 2027 au dimanche 2 janvier 2028.
        let week = "2027-12-26T23:00:00Z";
        assert_eq!(slot("30/12", "21h", week).as_deref(), Some("2027-12-30T20:00:00Z"));
        assert_eq!(slot("02/01", "21h", week).as_deref(), Some("2028-01-02T20:00:00Z"));
    }

    #[test]
    fn changement_d_heure() {
        let mars = "2027-03-21T23:00:00Z";
        assert_eq!(slot("28/03", "01h30", mars).as_deref(), Some("2027-03-28T00:30:00Z"));
        // 02:30 n'existe pas le 28 mars 2027 : décalé après le saut, comme sur le site.
        assert_eq!(slot("28/03", "02h30", mars).as_deref(), Some("2027-03-28T01:30:00Z"));
        assert_eq!(slot("28/03", "21h", mars).as_deref(), Some("2027-03-28T19:00:00Z"));
        // 02:30 existe deux fois le 31 octobre 2027 : la première (heure d'été).
        assert_eq!(slot("31/10", "02:30", "2027-10-24T22:00:00Z").as_deref(), Some("2027-10-31T00:30:00Z"));
    }
}
