//! Score dans le fil du match, cartes imposées (#88, SPEC §10) : saisie manche par manche en éphémère, puis message
//! public avec « Valider » et « Contester ».
//!
//! La saisie ne garde rien en mémoire : les manches déjà saisies voyagent dans les `custom_id` (`v1:score:game:<match>:ABA`).
//! Le message public vient toujours du gestionnaire de `match.score_submitted` (saisie depuis le bot, le site ou fin du
//! pick/ban) : il survit à une panne Discord au moment du clic, et un rejeu ne le reposte pas
//! (`matches.score_announced_for` vaut déjà l'échéance de validation).

use std::collections::HashMap;
use std::sync::Arc;

use jiff::Timestamp;
use jiff::tz::TimeZone;
use splat_core::splatoon::stage_name;
use splat_core::{Game, Side};
use splat_db::bot_events::BotEventRow;
use splat_db::scores::{confirm_score, contest_score, match_result, reporter_team, submit_score};
use splat_db::week_config::{WeekConfig, week_config};
use splat_db::week_start::{MatchThread, match_thread, set_score_announced};
use splat_db::{Db, Error, MapMode, MatchStatus, ts};
use uuid::Uuid;

use crate::announcements::{Env, payload_id, register_all};
use crate::events::Registry;
use crate::interactions::{Action, Modal, ModalField, Reply, sentence};
use crate::jobs::week_start::{at, zoned};
use crate::match_thread::refresh_first_message;
use crate::messages::{Button, ButtonStyle, Message, ThreadMessenger, neutralize};

pub const REASON_FIELD: &str = "motif";
pub const CANCELLED: &str = "Saisie annulée.";
pub const SUBMITTED: &str = "Score soumis : le message de validation arrive dans le fil.";
pub const VALIDATED: &str = "Score validé.";
pub const CONTESTED: &str = "Score contesté, le staff a été prévenu.";

/// Manches saisies dans un `custom_id` : 1 à 7 lettres `A`/`B`.
pub fn valid_games(s: &str) -> bool {
    (1..=7).contains(&s.len()) && s.bytes().all(|b| b == b'A' || b == b'B')
}

fn sides(s: &str) -> Vec<Side> {
    s.chars().filter_map(|c| Side::parse(&c.to_string())).collect()
}

/// Refus métier → réponse éphémère ; panne → erreur (réponse générique, journalisée).
fn refusal(e: Error) -> anyhow::Result<Reply> {
    match e {
        Error::NotCaptain
        | Error::NotOpponentCaptain
        | Error::MatchNotFound
        | Error::MatchNotPlayable
        | Error::PickbanMatch
        | Error::WeekNotConfigured
        | Error::InvalidScore(_)
        | Error::EmptyReason
        | Error::InvalidTransition(_) => Ok(Reply::Ephemeral(sentence(&e))),
        e => Err(e.into()),
    }
}

/// Ce qu'il faut pour écrire un score : le fil, les noms des équipes, les manches imposées.
struct Ctx {
    t: MatchThread,
    names: [String; 2],
    imposed: Vec<(i32, splat_core::Mode, String)>,
}

impl Ctx {
    fn name(&self, side: Side) -> String {
        neutralize(&self.names[if side == Side::A { 0 } else { 1 }])
    }

    /// Manches 1..n avec leur mode et carte imposés.
    fn games(&self, winners: &[Side]) -> Vec<Game> {
        winners
            .iter()
            .zip(&self.imposed)
            .map(|(&winner, (number, mode, stage))| Game { number: *number, mode: *mode, stage: stage.clone(), winner })
            .collect()
    }

    /// « **A** 4 – 1 **B** » puis une ligne par manche.
    fn summary(&self, games: &[Game]) -> String {
        let a = games.iter().filter(|g| g.winner == Side::A).count();
        let mut text = format!("**{}** {a} – {} **{}**", self.name(Side::A), games.len() - a, self.name(Side::B));
        for g in games {
            text += &format!("\n{}. {} — {} : **{}**", g.number, g.mode.name(), stage(&g.stage), self.name(g.winner));
        }
        text
    }
}

fn stage(id: &str) -> &str {
    stage_name(id).unwrap_or(id)
}

async fn load(db: &Db, match_id: Uuid) -> Result<Ctx, Error> {
    let t = match_thread(db, match_id).await?.ok_or(Error::MatchNotFound)?;
    let n = splat_db::notices::match_notice(db, match_id).await?.ok_or(Error::MatchNotFound)?;
    let imposed = match week_config(db, t.week_id).await? {
        Some(WeekConfig::Imposed { games }) => games,
        _ if t.map_mode == MapMode::Pickban => vec![],
        _ => return Err(Error::WeekNotConfigured),
    };
    Ok(Ctx { t, names: [n.team_a, n.team_b], imposed })
}

/// Étape de la saisie : manche suivante (« qui a gagné ? ») ou, dès 4 manches gagnées, récapitulatif.
fn entry_step(c: &Ctx, match_id: Uuid, done: &str) -> Message {
    let winners = sides(done);
    let games = c.games(&winners);
    let cancel = Button { custom_id: Action::ScoreCancel(match_id).custom_id(), label: "Annuler", style: ButtonStyle::Secondary };
    let a = winners.iter().filter(|&&s| s == Side::A).count();
    // `>=` : un `custom_id` forgé au-delà de la victoire aboutit au récapitulatif, que `submit_score` refusera.
    if a >= 4 || winners.len() - a >= 4 {
        let submit = Action::ScoreSubmit(match_id, done.into()).custom_id();
        let text = format!("Récapitulatif :\n{}\nSoumettre ce score ?", c.summary(&games));
        return Message {
            buttons: vec![Button { custom_id: submit, label: "Soumettre", style: ButtonStyle::Success }, cancel],
            ..Message::new(text)
        };
    }
    let Some((number, mode, stage_id)) = c.imposed.get(winners.len()) else {
        return Message::new(sentence(&Error::WeekNotConfigured));
    };
    let mut text = format!("Manche {number} — {}, {} : qui a gagné ?", mode.name(), stage(stage_id));
    text += &format!("\nÉquipe A : **{}** · Équipe B : **{}**", c.name(Side::A), c.name(Side::B));
    if !games.is_empty() {
        text += &format!("\n\nDéjà saisi : {}", c.summary(&games));
    }
    let pick = |side: Side, label| Button {
        custom_id: Action::ScoreGame(match_id, format!("{done}{}", side.code())).custom_id(),
        label,
        style: ButtonStyle::Primary,
    };
    Message { buttons: vec![pick(Side::A, "Équipe A"), pick(Side::B, "Équipe B"), cancel], ..Message::new(text) }
}

/// Bouton « Saisir le score » : première manche, pour un capitaine d'un match jouable en cartes imposées.
pub async fn start(db: &Db, user: Uuid, match_id: Uuid) -> anyhow::Result<Reply> {
    let c = match load(db, match_id).await {
        Ok(c) => c,
        Err(e) => return refusal(e),
    };
    if !matches!(c.t.status, MatchStatus::Scheduled | MatchStatus::InProgress) {
        return refusal(Error::MatchNotPlayable);
    }
    if c.t.map_mode == MapMode::Pickban {
        return refusal(Error::PickbanMatch);
    }
    let side = splat_db::teams::captain_side(&mut *db.acquire().await?, user, c.t.team_a_id, c.t.team_b_id).await?;
    if side.is_none() {
        return refusal(Error::NotCaptain);
    }
    Ok(Reply::EphemeralMessage(entry_step(&c, match_id, "")))
}

/// Un clic sur une équipe : l'étape suivante remplace le message éphémère. Les droits sont vérifiés à la soumission.
pub async fn step(db: &Db, match_id: Uuid, done: &str) -> anyhow::Result<Reply> {
    match load(db, match_id).await {
        Ok(c) => Ok(Reply::Update(entry_step(&c, match_id, done))),
        Err(e) => refusal(e),
    }
}

pub async fn submit(db: &Db, user: Uuid, match_id: Uuid, done: &str, now: Timestamp) -> anyhow::Result<Reply> {
    let games: Vec<(i32, Side)> = sides(done).into_iter().zip(1..).map(|(s, n)| (n, s)).collect();
    match submit_score(db, match_id, user, &games, now).await {
        Ok(()) => Ok(Reply::Update(Message::new(SUBMITTED))),
        Err(e) => refusal(e),
    }
}

/// Score enregistré, et l'équipe qui l'a saisi.
async fn recorded(db: &Db, c: &Ctx, match_id: Uuid) -> anyhow::Result<(String, Option<Timestamp>)> {
    let r = match_result(db, match_id).await?;
    let games: Vec<Game> = r.games.into_iter().filter(|g| g.number >= 1).collect();
    let mut text = c.summary(&games);
    if let Some(reporter) = r.reported_by {
        let team = reporter_team(&mut *db.acquire().await?, reporter, c.t.team_a_id, c.t.team_b_id).await?;
        if let Some(team) = team {
            text += &format!("\nSaisi par **{}**.", c.name(if team == c.t.team_a_id { Side::A } else { Side::B }));
        }
    }
    Ok((text, r.validation_deadline))
}

/// Valider : score validé, le message du score perd ses boutons.
pub async fn confirm(db: &Db, user: Uuid, match_id: Uuid, now: Timestamp) -> anyhow::Result<Reply> {
    if let Err(e) = confirm_score(db, match_id, user, now).await {
        return refusal(e);
    }
    Ok(Reply::Update(Message::new(with_summary(db, match_id, VALIDATED).await)))
}

/// « score, manches, équipe\n<statut> » ; après un changement déjà enregistré, une relecture en échec ne doit pas
/// faire croire à un échec : journalisée, le statut seul.
async fn with_summary(db: &Db, match_id: Uuid, status: &str) -> String {
    let summary = async { anyhow::Ok(recorded(db, &load(db, match_id).await?, match_id).await?.0) };
    match summary.await {
        Ok(text) => format!("{text}\n{status}"),
        Err(e) => {
            tracing::warn!("score du match {match_id} non relu : {e:#}");
            status.into()
        }
    }
}

/// Contester : la modale du motif, pour un capitaine adverse tant que le score attend sa validation (contrôle léger :
/// `contest_score` refait tout).
pub async fn contest_button(db: &Db, user: Uuid, match_id: Uuid) -> anyhow::Result<Reply> {
    let Some(t) = match_thread(db, match_id).await? else { return refusal(Error::MatchNotFound) };
    if t.status != MatchStatus::AwaitingValidation {
        return refusal(Error::InvalidTransition("le match n'attend pas de validation".into()));
    }
    let mut conn = db.acquire().await?;
    let reporter = match match_result(db, match_id).await?.reported_by {
        Some(r) => reporter_team(&mut conn, r, t.team_a_id, t.team_b_id).await?,
        None => None,
    };
    let opponent = if reporter == Some(t.team_a_id) { t.team_b_id } else { t.team_a_id };
    if reporter.is_none() || !splat_db::teams::is_captain(&mut conn, user, opponent).await? {
        return refusal(Error::NotOpponentCaptain);
    }
    Ok(Reply::Modal(Modal {
        custom_id: Action::ContestModal(match_id).custom_id(),
        title: "Contester le score",
        fields: vec![ModalField { custom_id: REASON_FIELD, label: "Motif", placeholder: "Manche 3 gagnée par nous" }],
    }))
}

/// Motif reçu : litige ouvert (la notification staff vient de `dispute.opened`), le message du score perd ses boutons.
pub async fn contest_submit(
    db: &Db,
    user: Uuid,
    match_id: Uuid,
    fields: &HashMap<String, String>,
    now: Timestamp,
) -> anyhow::Result<Reply> {
    let reason = fields.get(REASON_FIELD).map_or("", String::as_str);
    if let Err(e) = contest_score(db, match_id, user, reason, now).await {
        return refusal(e);
    }
    Ok(Reply::Update(Message::new(with_summary(db, match_id, CONTESTED).await)))
}

/// `match.score_submitted` `{match_id}` : message du score dans le fil, avec « Valider » et « Contester », puis le
/// premier message perd « Saisir le score » (dans tous les cas, idempotent). Rien d'autre si le match n'attend plus de
/// validation, n'a pas de fil, ou si ce score est déjà annoncé (rejeu). Un crash entre l'envoi et l'enregistrement peut
/// doubler le message (au moins une fois).
pub async fn handle_score_submitted<M: ThreadMessenger>(env: &Env<M>, ev: &BotEventRow) -> anyhow::Result<()> {
    let (db, match_id) = (&env.db, payload_id(ev, "match_id")?);
    if let Err(e) = refresh_first_message(db, &env.discord, match_id).await {
        tracing::warn!("premier message du fil du match {match_id} non modifié : {e:#}");
    }
    let c = match load(db, match_id).await {
        Ok(c) => c,
        Err(Error::MatchNotFound) => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    let Some(thread) = &c.t.thread_id else { return Ok(()) };
    if c.t.status != MatchStatus::AwaitingValidation {
        return Ok(());
    }
    let (text, deadline) = recorded(db, &c, match_id).await?;
    let Some(deadline) = deadline else { return Ok(()) };
    if c.t.score_announced_for.map(|a| a.to_jiff()) == Some(deadline) {
        return Ok(());
    }
    let tz = TimeZone::get(&c.t.timezone).unwrap_or(TimeZone::UTC);
    let text = format!("Score proposé :\n{text}\nValidation automatique le {} sans réponse.", at(&zoned(ts(deadline), &tz)));
    let buttons = vec![
        Button { custom_id: Action::ConfirmScore(match_id).custom_id(), label: "Valider", style: ButtonStyle::Success },
        Button { custom_id: Action::ContestScore(match_id).custom_id(), label: "Contester", style: ButtonStyle::Danger },
    ];
    let id = env.discord.post_message(thread, &Message { buttons, ..Message::new(text) }).await?;
    set_score_announced(db, match_id, &id, ts(deadline)).await?;
    Ok(())
}

/// Résultat définitif (validation, y compris automatique, décision du staff, forfait) : le premier message et le message
/// du score perdent leurs boutons. Au mieux (journalisé) et idempotent : rejoué avec l'annonce si elle échoue.
async fn close_thread<M: ThreadMessenger>(env: &Env<M>, match_id: Uuid) -> anyhow::Result<()> {
    let db = &env.db;
    refresh_first_message(db, &env.discord, match_id).await?;
    let Some(t) = match_thread(db, match_id).await? else { return Ok(()) };
    let (Some(thread), Some(message)) = (&t.thread_id, &t.score_message_id) else { return Ok(()) };
    let content = match t.status {
        MatchStatus::Validated => with_summary(db, match_id, VALIDATED).await,
        MatchStatus::Forfeit => String::new(),
        _ => return Ok(()),
    };
    // Contenu vide (forfait) : seuls les boutons disparaissent.
    env.discord.edit_message(thread, message, &Message { content, ..Default::default() }).await
}

/// `match.result_final` : le fil est nettoyé, puis l'annonce de `#résultats` (gestionnaire de #91, inchangé).
pub async fn handle_result_final<M: ThreadMessenger>(env: &Env<M>, ev: &BotEventRow) -> anyhow::Result<()> {
    let match_id = payload_id(ev, "match_id")?;
    if let Err(e) = close_thread(env, match_id).await {
        tracing::warn!("fil du match {match_id} non nettoyé : {e:#}");
    }
    crate::announcements::handle_result_final(env, ev).await
}

/// À appeler après `announcements::register` : remplace son gestionnaire de `match.result_final` par
/// [`handle_result_final`], qui l'appelle (les faux des tests d'annonces n'ont pas de messages modifiables).
pub fn register<M: ThreadMessenger + 'static>(registry: &mut Registry, env: Arc<Env<M>>) {
    register_all!(registry, env,
        "match.score_submitted" => handle_score_submitted,
        "match.result_final" => handle_result_final,
    );
}
