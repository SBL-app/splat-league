//! Boutons et modales (composants Discord) : routage par `custom_id`, gestionnaires testables hors Discord.
//!
//! `custom_id` = `v1:<domaine>:<action>:<uuid>[:<suite>]` (100 caractères au plus, limite Discord) ; `<suite>`, facultative,
//! porte un petit état (ex. manches déjà saisies). Le préfixe de version change
//! si le format change : un bouton d'un ancien message reçoit alors « bouton obsolète » au lieu d'une action au hasard.

use std::collections::HashMap;

use jiff::Timestamp;
use poise::serenity_prelude as serenity;
use splat_db::Db;
use uuid::Uuid;

use crate::messages::{Message, SerenityMessenger, ThreadMessenger, action_rows};
use crate::{FAILURE, pickban, postponements, scores, slots};

pub const OBSOLETE: &str = "Ce bouton n'est plus valable.";
/// Clé de `Input.fields` qui porte la valeur choisie dans un menu déroulant.
pub const SELECTED: &str = "valeur";

/// Une action par `custom_id` : ajouter une variante ici, sa clé dans `key_and_id` et `parse`, sa branche dans
/// [`handle`]. Une variante qui porte une suite la reçoit de `parse` (`rest`) et la rend dans `key_and_id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Bouton « Proposer un créneau » du premier message (uuid du match) : ouvre la modale.
    ProposeSlot(Uuid),
    /// Modale de proposition validée (uuid du match).
    SlotModal(Uuid),
    AcceptSlot(Uuid),
    WithdrawSlot(Uuid),
    /// Bouton « Saisir le score » du premier message (uuid du match) : première manche, en éphémère.
    ScoreStart(Uuid),
    /// Manches saisies jusqu'ici (`A`/`B`, une lettre par manche) : manche suivante ou récapitulatif.
    ScoreGame(Uuid, String),
    ScoreSubmit(Uuid, String),
    ScoreCancel(Uuid),
    /// Boutons du message du score dans le fil (uuid du match).
    ConfirmScore(Uuid),
    /// Ouvre la modale du motif ; `ContestModal` la reçoit.
    ContestScore(Uuid),
    ContestModal(Uuid),
    /// Bouton « Lancer le match » du premier message (uuid du match) : début du pick/ban.
    PickbanStart(Uuid),
    /// Vainqueur d'une manche du pick/ban : `<manche><A|B>` (ex. `3A`).
    PickbanWin(Uuid, String),
    /// Menu des cartes (ban ou pick) de la manche `<manche>` ; la carte arrive dans `Input.fields[SELECTED]`.
    PickbanStage(Uuid, String),
    /// Bouton « Demander un report » du premier message (uuid du match).
    RequestPostponement(Uuid),
    /// « Accepter » / « Refuser » une demande de report (uuid du report).
    AcceptPostponement(Uuid),
    RefusePostponement(Uuid),
}

impl Action {
    /// Clé `<domaine>:<action>`, uuid et suite éventuelle.
    fn key_and_id(&self) -> (&'static str, Uuid, Option<&str>) {
        match self {
            Action::ProposeSlot(id) => ("slot:propose", *id, None),
            Action::SlotModal(id) => ("slot:modal", *id, None),
            Action::AcceptSlot(id) => ("slot:accept", *id, None),
            Action::WithdrawSlot(id) => ("slot:withdraw", *id, None),
            Action::ScoreStart(id) => ("score:start", *id, None),
            Action::ScoreGame(id, games) => ("score:game", *id, Some(games)),
            Action::ScoreSubmit(id, games) => ("score:submit", *id, Some(games)),
            Action::ScoreCancel(id) => ("score:cancel", *id, None),
            Action::ConfirmScore(id) => ("score:confirm", *id, None),
            Action::ContestScore(id) => ("score:contest", *id, None),
            Action::ContestModal(id) => ("score:motif", *id, None),
            Action::PickbanStart(id) => ("pickban:start", *id, None),
            Action::PickbanWin(id, rest) => ("pickban:win", *id, Some(rest)),
            Action::PickbanStage(id, game) => ("pickban:stage", *id, Some(game)),
            Action::RequestPostponement(id) => ("postpone:request", *id, None),
            Action::AcceptPostponement(id) => ("postpone:accept", *id, None),
            Action::RefusePostponement(id) => ("postpone:refuse", *id, None),
        }
    }

    pub fn custom_id(&self) -> String {
        match self.key_and_id() {
            (key, id, None) => format!("v1:{key}:{id}"),
            (key, id, Some(rest)) => format!("v1:{key}:{id}:{rest}"),
        }
    }

    pub fn parse(custom_id: &str) -> Option<Action> {
        let mut parts = custom_id.strip_prefix("v1:")?.splitn(4, ':');
        let (domain, action, id) = (parts.next()?, parts.next()?, parts.next()?.parse().ok()?);
        let rest = parts.next();
        Some(match (domain, action, rest) {
            ("slot", "propose", None) => Action::ProposeSlot(id),
            ("slot", "modal", None) => Action::SlotModal(id),
            ("slot", "accept", None) => Action::AcceptSlot(id),
            ("slot", "withdraw", None) => Action::WithdrawSlot(id),
            ("score", "start", None) => Action::ScoreStart(id),
            ("score", "game", Some(g)) if scores::valid_games(g) => Action::ScoreGame(id, g.into()),
            ("score", "submit", Some(g)) if scores::valid_games(g) => Action::ScoreSubmit(id, g.into()),
            ("score", "cancel", None) => Action::ScoreCancel(id),
            ("score", "confirm", None) => Action::ConfirmScore(id),
            ("score", "contest", None) => Action::ContestScore(id),
            ("score", "motif", None) => Action::ContestModal(id),
            ("pickban", "start", None) => Action::PickbanStart(id),
            ("pickban", "win", Some(w)) if pickban::parse_win(w).is_some() => Action::PickbanWin(id, w.into()),
            ("pickban", "stage", Some(g)) if pickban::parse_game(g).is_some() => Action::PickbanStage(id, g.into()),
            ("postpone", "request", None) => Action::RequestPostponement(id),
            ("postpone", "accept", None) => Action::AcceptPostponement(id),
            ("postpone", "refuse", None) => Action::RefusePostponement(id),
            _ => return None,
        })
    }

    /// Une modale doit être la première réponse : pas d'accusé de réception avant le gestionnaire.
    fn opens_modal(&self) -> bool {
        matches!(self, Action::ProposeSlot(_) | Action::ContestScore(_))
    }
}

/// Ce que Discord transmet d'une interaction, réduit à ce dont les gestionnaires ont besoin.
#[derive(Debug, Clone)]
pub struct Input {
    pub action: Action,
    pub discord_id: String,
    pub discord_username: String,
    /// Champs d'une modale, par `custom_id` ; vide pour un bouton.
    pub fields: HashMap<String, String>,
    pub now: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    Modal(Modal),
    /// Réponse visible du seul auteur (erreur, refus).
    Ephemeral(String),
    /// Message visible du seul auteur, avec boutons (étape d'une saisie en plusieurs clics).
    EphemeralMessage(Message),
    /// Remplace le message dont le bouton a été cliqué (contenu non vide et boutons).
    Update(Message),
    /// Rien à dire : l'effet est visible dans le fil.
    Done,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Modal {
    pub custom_id: String,
    pub title: &'static str,
    pub fields: Vec<ModalField>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModalField {
    pub custom_id: &'static str,
    pub label: &'static str,
    pub placeholder: &'static str,
}

/// Gestionnaire d'une interaction ; les messages du fil passent par `gw`.
pub async fn handle<G: ThreadMessenger>(db: &Db, gw: &G, input: &Input) -> anyhow::Result<Reply> {
    let user = splat_db::standings::upsert_discord_user(db, &input.discord_id, &input.discord_username).await?;
    match input.action.clone() {
        Action::ProposeSlot(m) => slots::propose_button(db, user, m).await,
        Action::SlotModal(m) => slots::propose_submit(db, gw, user, m, &input.fields, input.now).await,
        Action::AcceptSlot(s) => slots::accept(db, user, s, input.now).await,
        Action::WithdrawSlot(s) => slots::withdraw(db, gw, user, s).await,
        Action::ScoreStart(m) => scores::start(db, user, m).await,
        Action::ScoreGame(m, games) => scores::step(db, m, &games).await,
        Action::ScoreSubmit(m, games) => scores::submit(db, user, m, &games, input.now).await,
        Action::ScoreCancel(_) => Ok(Reply::Update(Message::new(scores::CANCELLED))),
        Action::ConfirmScore(m) => scores::confirm(db, user, m, input.now).await,
        Action::ContestScore(m) => scores::contest_button(db, user, m).await,
        Action::ContestModal(m) => scores::contest_submit(db, user, m, &input.fields, input.now).await,
        Action::PickbanStart(m) => pickban::start(db, gw, user, m, input.now).await,
        Action::PickbanWin(m, w) => pickban::win(db, gw, user, m, &w, input.now).await,
        Action::PickbanStage(m, g) => pickban::choose(db, gw, user, m, &g, &input.fields, input.now).await,
        Action::RequestPostponement(m) => postponements::request(db, user, m, input.now).await,
        Action::AcceptPostponement(p) => postponements::respond(db, user, p, true).await,
        Action::RefusePostponement(p) => postponements::respond(db, user, p, false).await,
    }
}

/// Erreur métier en phrase : « Pas capitaine de l'équipe. »
pub fn sentence(e: &splat_db::Error) -> String {
    let text = e.to_string();
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |c| format!("{}{}.", c.to_uppercase(), chars.as_str()))
}

enum Source<'a> {
    Component(&'a serenity::ComponentInteraction),
    Modal(&'a serenity::ModalInteraction),
}

impl Source<'_> {
    async fn respond(&self, http: &serenity::Http, r: serenity::CreateInteractionResponse) -> serenity::Result<()> {
        match self {
            Source::Component(c) => c.create_response(http, r).await,
            Source::Modal(m) => m.create_response(http, r).await,
        }
    }
    async fn followup(&self, http: &serenity::Http, f: serenity::CreateInteractionResponseFollowup) -> serenity::Result<()> {
        match self {
            Source::Component(c) => c.create_followup(http, f).await.map(drop),
            Source::Modal(m) => m.create_followup(http, f).await.map(drop),
        }
    }
    /// Après l'accusé de réception d'un bouton : modifie le message cliqué.
    async fn edit_response(&self, http: &serenity::Http, e: serenity::EditInteractionResponse) -> serenity::Result<()> {
        match self {
            Source::Component(c) => c.edit_response(http, e).await.map(drop),
            Source::Modal(m) => m.edit_response(http, e).await.map(drop),
        }
    }
}

fn modal_fields(m: &serenity::ModalInteraction) -> HashMap<String, String> {
    m.data
        .components
        .iter()
        .flat_map(|row| &row.components)
        .filter_map(|c| match c {
            serenity::ActionRowComponent::InputText(t) => Some((t.custom_id.clone(), t.value.clone().unwrap_or_default())),
            _ => None,
        })
        .collect()
}

/// Valeur choisie dans un menu déroulant ; vide pour un bouton.
fn selected(c: &serenity::ComponentInteraction) -> HashMap<String, String> {
    match &c.data.kind {
        serenity::ComponentInteractionDataKind::StringSelect { values } => {
            values.first().map(|v| (SELECTED.to_string(), v.clone())).into_iter().collect()
        }
        _ => HashMap::new(),
    }
}

fn ephemeral(text: &str) -> serenity::CreateInteractionResponse {
    serenity::CreateInteractionResponse::Message(serenity::CreateInteractionResponseMessage::new().content(text).ephemeral(true))
}

/// Câblage serenity : boutons et modales. Les commandes slash restent à poise.
pub async fn on_interaction(ctx: &serenity::Context, db: &Db, interaction: &serenity::Interaction) -> anyhow::Result<()> {
    let (source, custom_id, user, fields) = match interaction {
        serenity::Interaction::Component(c) => (Source::Component(c), &c.data.custom_id, &c.user, selected(c)),
        serenity::Interaction::Modal(m) => (Source::Modal(m), &m.data.custom_id, &m.user, modal_fields(m)),
        _ => return Ok(()),
    };
    let http = &ctx.http;
    let Some(action) = Action::parse(custom_id) else {
        source.respond(http, ephemeral(OBSOLETE)).await?;
        return Ok(());
    };
    // Discord exige une réponse sous 3 s : accusé de réception d'abord, sauf pour ouvrir une modale.
    let deferred = !action.opens_modal();
    if deferred {
        source.respond(http, serenity::CreateInteractionResponse::Acknowledge).await?;
    }
    let input =
        Input { action, discord_id: user.id.to_string(), discord_username: user.name.clone(), fields, now: Timestamp::now() };
    let reply = handle(db, &SerenityMessenger(http.clone()), &input).await.unwrap_or_else(|e| {
        tracing::error!("interaction {custom_id} : {e:#}");
        Reply::Ephemeral(FAILURE.into())
    });
    match reply {
        Reply::Modal(m) => {
            let rows = m
                .fields
                .iter()
                .map(|f| {
                    serenity::CreateActionRow::InputText(
                        serenity::CreateInputText::new(serenity::InputTextStyle::Short, f.label, f.custom_id)
                            .placeholder(f.placeholder),
                    )
                })
                .collect();
            let modal = serenity::CreateModal::new(m.custom_id, m.title).components(rows);
            source.respond(http, serenity::CreateInteractionResponse::Modal(modal)).await?;
        }
        Reply::Ephemeral(text) if deferred => {
            source.followup(http, serenity::CreateInteractionResponseFollowup::new().content(text).ephemeral(true)).await?;
        }
        Reply::Ephemeral(text) => source.respond(http, ephemeral(&text)).await?,
        Reply::EphemeralMessage(msg) if deferred => {
            let f = serenity::CreateInteractionResponseFollowup::new()
                .content(msg.content)
                .components(action_rows(&msg.buttons))
                .ephemeral(true);
            source.followup(http, f).await?;
        }
        Reply::EphemeralMessage(msg) => {
            let m = serenity::CreateInteractionResponseMessage::new()
                .content(msg.content)
                .components(action_rows(&msg.buttons))
                .ephemeral(true);
            source.respond(http, serenity::CreateInteractionResponse::Message(m)).await?;
        }
        Reply::Update(msg) if deferred => {
            let e = serenity::EditInteractionResponse::new().content(msg.content).components(action_rows(&msg.buttons));
            source.edit_response(http, e).await?;
        }
        Reply::Update(msg) => {
            let m = serenity::CreateInteractionResponseMessage::new().content(msg.content).components(action_rows(&msg.buttons));
            source.respond(http, serenity::CreateInteractionResponse::UpdateMessage(m)).await?;
        }
        Reply::Done if deferred => {}
        Reply::Done => source.respond(http, serenity::CreateInteractionResponse::Acknowledge).await?,
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_id_aller_retour_et_borne() {
        let id = Uuid::new_v4();
        for a in [
            Action::ProposeSlot(id),
            Action::SlotModal(id),
            Action::AcceptSlot(id),
            Action::WithdrawSlot(id),
            Action::RequestPostponement(id),
            Action::AcceptPostponement(id),
            Action::RefusePostponement(id),
        ] {
            let s = a.custom_id();
            assert!(s.len() <= 100, "{s}");
            assert_eq!(Action::parse(&s), Some(a));
        }
        // Suite inattendue pour une action qui n'en porte pas : refusée.
        assert_eq!(Action::parse(&format!("v1:slot:accept:{id}:ABAB")), None);
        let score = [
            Action::ScoreStart(id),
            Action::ScoreGame(id, "A".into()),
            Action::ScoreSubmit(id, "BAAAABB".into()),
            Action::ScoreCancel(id),
            Action::ConfirmScore(id),
            Action::ContestScore(id),
            Action::ContestModal(id),
        ];
        for a in score {
            let s = a.custom_id();
            assert!(s.len() <= 100, "{s}");
            assert_eq!(Action::parse(&s), Some(a));
        }
        // Manches : `A`/`B` seulement, 1 à 7.
        for bad in ["", "ABC", "AAAABBBB", "a"] {
            assert_eq!(Action::parse(&format!("v1:score:game:{id}:{bad}")), None, "{bad}");
        }
        assert_eq!(Action::parse(&format!("v1:score:game:{id}")), None);
        for a in [Action::PickbanStart(id), Action::PickbanWin(id, "0A".into()), Action::PickbanStage(id, "7".into())] {
            let s = a.custom_id();
            assert!(s.len() <= 100, "{s}");
            assert_eq!(Action::parse(&s), Some(a));
        }
        for (action, bad) in [("win", "8A"), ("win", "3"), ("win", "3C"), ("win", "-1A"), ("stage", "0"), ("stage", "x")] {
            assert_eq!(Action::parse(&format!("v1:pickban:{action}:{id}:{bad}")), None, "{action} {bad}");
        }
        assert_eq!(Action::AcceptSlot(id).custom_id(), format!("v1:slot:accept:{id}"));
        assert_eq!(Action::parse(&format!("v2:slot:accept:{id}")), None);
        assert_eq!(Action::parse(&format!("v1:slot:inconnu:{id}")), None);
        assert_eq!(Action::parse("v1:slot:accept:pas-un-uuid"), None);
    }

    #[test]
    fn erreur_en_phrase() {
        assert_eq!(sentence(&splat_db::Error::NotCaptain), "Pas capitaine de l'équipe.");
    }
}
