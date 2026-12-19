//! Pick/ban en direct dans le fil du match (#90, SPEC §9) : « Lancer le match » sur le premier message, puis un
//! **message de déroulé** unique, réécrit après chaque étape (boutons du vainqueur, menu des cartes).
//!
//! Tout l'état est en base (`splat_db::pickban`), revalidé sous verrou à chaque clic ; les `custom_id` portent le numéro
//! de manche, pour qu'un clic sur un message en retard ne compte pas pour la manche suivante. Délais dépassés : tâche
//! `pickban-timeouts` (boucle de 5 s, [`apply_timeouts`]), qui reprend aussi les déroulés après un redémarrage.

use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};

use jiff::{SignedDuration, Timestamp};
use splat_core::pickban::{Action as Step, Phase, PickBanState, available_stages};
use splat_core::splatoon::stage_name;
use splat_core::{Mode, Side};
use splat_db::pickban::{
    all_matches_with_pickban_in_progress, apply_pickban_timeout, claim_pickban_message, forget_pickban_message,
    mark_pickban_help_shown, pickban_message_id, pickban_state, pickban_timeout_sec, record_pickban_step, start_pickban_match,
};
use splat_db::week_start::match_thread;
use splat_db::{Db, Error, PickbanKind};
use uuid::Uuid;

use crate::interactions::{Action, Reply, SELECTED, sentence};
use crate::jobs::JobCtx;
use crate::match_thread::refresh_first_message;
use crate::messages::{Button, ButtonStyle, Message, Select, SerenityMessenger, ThreadMessenger, UnknownMessage, neutralize};

pub const STALE: &str = "Cette étape est passée : voyez le message de déroulé.";
/// Texte d'un message de déroulé posté en double (perdant de la réservation), sans composants.
pub const DUPLICATE: &str = "Déroulé en double : suivez l'autre message de déroulé du fil.";

/// Suite de `v1:pickban:win` : `<manche 0..7><A|B>`.
pub fn parse_win(s: &str) -> Option<(i32, Side)> {
    let (game, side) = s.split_at_checked(s.len().checked_sub(1)?)?;
    let game: i32 = game.parse().ok().filter(|g| (0..=7).contains(g))?;
    Some((game, Side::parse(side)?))
}

/// Suite de `v1:pickban:stage` : manche 1..7.
pub fn parse_game(s: &str) -> Option<i32> {
    s.parse().ok().filter(|g| (1..=7).contains(g))
}

/// SPEC §9 en 5 lignes, montré une fois à chaque capitaine.
pub fn help(timeout_sec: i32) -> String {
    format!(
        "Pick/ban, mode d'emploi :\n\
         1. Manche 0 en Guerre de territoire, carte imposée : elle ne compte pas, son gagnant bannit pour la manche 1.\n\
         2. À chaque manche, le gagnant de la précédente bannit, le perdant choisit la carte dans le mode de la manche.\n\
         3. Une carte déjà jouée dans le match n'est plus proposée.\n\
         4. Délai par action : {timeout_sec} s ; dépassé, pas de ban, ou carte tirée au hasard.\n\
         5. Après chaque manche, n'importe quel capitaine clique sur le vainqueur ; premier à 4 manches."
    )
}

/// Refus métier → réponse éphémère ; panne → erreur (réponse générique, journalisée).
fn refusal(e: Error) -> anyhow::Result<Reply> {
    match e {
        Error::NotCaptain
        | Error::MatchNotFound
        | Error::NotPickbanMatch
        | Error::WeekNotConfigured
        | Error::InvalidWeekConfig(_)
        | Error::PickbanRule(_)
        | Error::InvalidTransition(_) => Ok(Reply::Ephemeral(sentence(&e))),
        e => Err(e.into()),
    }
}

/// La première fois qu'un capitaine agit sur un pick/ban, l'aide accompagne la réponse.
async fn with_help(db: &Db, user: Uuid, match_id: Uuid, now: Timestamp, reply: Reply) -> anyhow::Result<Reply> {
    if !mark_pickban_help_shown(db, user, now).await? {
        return Ok(reply);
    }
    let help = help(pickban_timeout_sec(db, match_id).await?);
    Ok(Reply::Ephemeral(match reply {
        Reply::Ephemeral(text) => format!("{text}\n\n{help}"),
        _ => help,
    }))
}

/// Côté du capitaine dans le match, `None` s'il n'est capitaine d'aucune des deux équipes.
async fn captain_side(db: &Db, user: Uuid, match_id: Uuid) -> Result<Option<Side>, Error> {
    let t = match_thread(db, match_id).await?.ok_or(Error::MatchNotFound)?;
    splat_db::teams::captain_side(&mut *db.acquire().await?, user, t.team_a_id, t.team_b_id).await
}

/// Le message de déroulé suit l'état en base : réécrit, ou posté s'il est à poster (lancé sans message retenu). Rien
/// sans lancement par le bot. Deux posts concurrents : un seul est retenu (réservation atomique), l'autre est vidé de ses
/// composants. Un message disparu (« Unknown Message ») redevient à poster ; une panne passagère le garde.
pub async fn refresh_progress<G: ThreadMessenger>(db: &Db, gw: &G, match_id: Uuid) -> anyhow::Result<()> {
    let Some(t) = match_thread(db, match_id).await? else { return Ok(()) };
    let Some(thread) = &t.thread_id else { return Ok(()) };
    let Some(current) = pickban_message_id(db, match_id).await? else { return Ok(()) };
    let (state, last) = pickban_state(db, match_id).await?;
    let n = splat_db::notices::match_notice(db, match_id).await?.ok_or(Error::MatchNotFound)?;
    let timeout = SignedDuration::from_secs(pickban_timeout_sec(db, match_id).await?.into());
    let msg = progress(match_id, &state, last.map(|l| l + timeout), [&n.team_a, &n.team_b]);
    if current.is_empty() {
        let id = gw.post_message(thread, &msg).await?;
        if !claim_pickban_message(db, match_id, &id).await? {
            gw.edit_message(thread, &id, &Message::new(DUPLICATE)).await?;
        }
        return Ok(());
    }
    let edited = gw.edit_message(thread, &current, &msg).await;
    if let Err(e) = &edited
        && e.is::<UnknownMessage>()
    {
        forget_pickban_message(db, match_id, &current).await?;
    }
    edited
}

fn stage(id: &str) -> &str {
    stage_name(id).unwrap_or(id)
}

fn mode(state: &PickBanState, game: i32) -> Mode {
    if game == 0 { state.config.game0_mode } else { state.config.modes[(game - 1) as usize] }
}

/// Texte et composants du message de déroulé ; `deadline` : fin du délai de l'action attendue.
pub fn progress(match_id: Uuid, state: &PickBanState, deadline: Option<Timestamp>, names: [&str; 2]) -> Message {
    let name = |side: Side| neutralize(names[if side == Side::A { 0 } else { 1 }]);
    let wins = |side: Side| state.games.iter().filter(|g| g.number >= 1 && g.winner == side).count();
    let mut text = format!("**Pick/ban** — **{}** {} – {} **{}**", name(Side::A), wins(Side::A), wins(Side::B), name(Side::B));
    for g in &state.games {
        let note = if g.number == 0 { " (ne compte pas)" } else { "" };
        text += &format!("\n{}. {} — {} : **{}**{note}", g.number, g.mode.name(), stage(&g.stage), name(g.winner));
    }
    if !state.bans.is_empty() {
        text += &format!("\nCartes bannies : {}", state.bans.iter().map(|s| stage(s)).collect::<Vec<_>>().join(", "));
    }
    let delay = deadline.map_or_else(String::new, |d| format!(" Fin du délai <t:{}:R>.", d.as_second()));
    let menu = |game: i32, placeholder| Select {
        custom_id: Action::PickbanStage(match_id, game.to_string()).custom_id(),
        placeholder,
        options: available_stages(state).into_iter().map(|s| (s.clone(), stage(&s).to_string())).collect(),
    };
    let mut msg = Message::default();
    match &state.phase {
        Phase::AwaitingResult { game, stage: s } => {
            let m = mode(state, *game).name();
            text += &format!("\n\nManche {game} — {m}, {} : qui a gagné ? (n'importe quel capitaine)", stage(s));
            text += &format!("\nÉquipe A : **{}** · Équipe B : **{}**", name(Side::A), name(Side::B));
            let win = |side: Side, label| Button {
                custom_id: Action::PickbanWin(match_id, format!("{game}{}", side.code())).custom_id(),
                label,
                style: ButtonStyle::Primary,
            };
            msg.buttons = vec![win(Side::A, "Équipe A"), win(Side::B, "Équipe B")];
        }
        Phase::Ban { game, by, remaining } => {
            let m = mode(state, *game).name();
            text += &format!("\n\nManche {game} — {m} : **{}** bannit une carte (encore {remaining}).{delay}", name(*by));
            msg.select = Some(menu(*game, "Bannir une carte"));
        }
        Phase::Pick { game, by } => {
            let m = mode(state, *game).name();
            text += &format!("\n\nManche {game} — {m} : **{}** choisit la carte.{delay}", name(*by));
            msg.select = Some(menu(*game, "Choisir la carte"));
        }
        Phase::Done { winner } => {
            text += &format!(
                "\n\nPick/ban terminé : **{}** gagne. Le score attend la validation de l'équipe adverse.",
                name(*winner)
            );
        }
    }
    Message { content: Message::new(text).content, ..msg }
}

/// Une étape par un capitaine : `step` traduit la phase courante et son côté en action, `None` si le clic vient d'un
/// message en retard. Le service revalide tout (côté, phase, carte) sous verrou.
async fn play<G: ThreadMessenger>(
    db: &Db,
    gw: &G,
    user: Uuid,
    match_id: Uuid,
    now: Timestamp,
    step: impl FnOnce(&Phase, Side) -> Option<Step>,
) -> anyhow::Result<Reply> {
    let side = match captain_side(db, user, match_id).await {
        Ok(Some(side)) => side,
        Ok(None) => return refusal(Error::NotCaptain),
        Err(e) => return refusal(e),
    };
    let state = match pickban_state(db, match_id).await {
        Ok((state, _)) => state,
        Err(e) => return refusal(e),
    };
    let reply = match step(&state.phase, side) {
        None => Reply::Ephemeral(STALE.into()),
        Some(action) => match record_pickban_step(db, match_id, user, action, now).await {
            Ok(_) => {
                if let Err(e) = refresh_progress(db, gw, match_id).await {
                    tracing::warn!("déroulé du pick/ban du match {match_id} non mis à jour : {e:#}");
                }
                Reply::Done
            }
            Err(e) => refusal(e)?,
        },
    };
    with_help(db, user, match_id, now, reply).await
}

/// « Lancer le match » : le pick/ban commence, le message de déroulé est posté, le bouton quitte le premier message.
pub async fn start<G: ThreadMessenger>(db: &Db, gw: &G, user: Uuid, match_id: Uuid, now: Timestamp) -> anyhow::Result<Reply> {
    match captain_side(db, user, match_id).await {
        Ok(Some(_)) => {}
        Ok(None) => return refusal(Error::NotCaptain),
        Err(e) => return refusal(e),
    }
    let reply = match start_pickban_match(db, match_id, user, now).await {
        Ok(()) => {
            // Échec : journalisé, la tâche des délais poste le message manquant.
            if let Err(e) = refresh_progress(db, gw, match_id).await {
                tracing::warn!("déroulé du pick/ban du match {match_id} non posté : {e:#}");
            }
            if let Err(e) = refresh_first_message(db, gw, match_id).await {
                tracing::warn!("premier message du fil du match {match_id} non modifié : {e:#}");
            }
            Reply::Done
        }
        Err(e) => refusal(e)?,
    };
    with_help(db, user, match_id, now, reply).await
}

/// Vainqueur d'une manche : n'importe quel capitaine des deux équipes (SPEC §9.6).
pub async fn win<G: ThreadMessenger>(
    db: &Db,
    gw: &G,
    user: Uuid,
    match_id: Uuid,
    suite: &str,
    now: Timestamp,
) -> anyhow::Result<Reply> {
    let Some((game, winner)) = parse_win(suite) else { return Ok(Reply::Ephemeral(STALE.into())) };
    play(db, gw, user, match_id, now, |phase, _| match phase {
        Phase::AwaitingResult { game: g, .. } if *g == game => Some(Step::Result { winner }),
        _ => None,
    })
    .await
}

/// Carte choisie dans le menu : ban ou pick, au nom du côté du capitaine (le service refuse le mauvais côté).
pub async fn choose<G: ThreadMessenger>(
    db: &Db,
    gw: &G,
    user: Uuid,
    match_id: Uuid,
    suite: &str,
    fields: &HashMap<String, String>,
    now: Timestamp,
) -> anyhow::Result<Reply> {
    let (Some(game), Some(stage)) = (parse_game(suite), fields.get(SELECTED).cloned()) else {
        return Ok(Reply::Ephemeral(STALE.into()));
    };
    play(db, gw, user, match_id, now, |phase, by| match phase {
        Phase::Ban { game: g, .. } if *g == game => Some(Step::Ban { by, stage }),
        Phase::Pick { game: g, .. } if *g == game => Some(Step::Pick { by, stage }),
        _ => None,
    })
    .await
}

/// Nombre dans [0, 1) pour le tirage d'une carte après délai (bits aléatoires d'un UUID v4 : pas de dépendance).
fn random() -> f64 {
    (Uuid::new_v4().as_u64_pair().1 & ((1 << 53) - 1)) as f64 / (1u64 << 53) as f64
}

/// Matchs déjà signalés en échec : un seul `warn` par match tant qu'il échoue, puis `debug` (la boucle tourne toutes
/// les 5 s).
static FAILING: LazyLock<Mutex<HashSet<Uuid>>> = LazyLock::new(Default::default);

/// Délais dépassés de tous les pick/ban en cours (`apply_pickban_timeout` ne fait rien avant l'échéance ni si quelqu'un a
/// joué entre-temps), puis message de déroulé mis à jour ; un message à poster (lancé par le bot, jamais retenu ou
/// disparu) est posté. Un match passé en cours sans lancement par le bot (import SplatNet) n'a pas de déroulé. Un match
/// en échec est journalisé sans bloquer les autres. Renvoie les matchs dont un délai a été appliqué.
pub async fn apply_timeouts<G: ThreadMessenger>(db: &Db, gw: &G, now: Timestamp) -> anyhow::Result<Vec<Uuid>> {
    let mut applied = vec![];
    for match_id in all_matches_with_pickban_in_progress(db).await? {
        let one = async {
            let (state, _) = pickban_state(db, match_id).await?;
            let expected = match state.phase {
                Phase::Ban { game, .. } => Some((game, PickbanKind::Ban)),
                Phase::Pick { game, .. } => Some((game, PickbanKind::Pick)),
                _ => None,
            };
            let timed_out = match expected {
                Some(e) => apply_pickban_timeout(db, match_id, e, now, random).await?.is_some(),
                None => false,
            };
            if timed_out || pickban_message_id(db, match_id).await?.is_some_and(|id| id.is_empty()) {
                refresh_progress(db, gw, match_id).await?;
            }
            anyhow::Ok(timed_out)
        };
        let result = one.await;
        let first_failure = {
            let mut failing = FAILING.lock().unwrap();
            match &result {
                Ok(_) => {
                    failing.remove(&match_id);
                    false
                }
                Err(_) => failing.insert(match_id),
            }
        };
        match result {
            Ok(true) => applied.push(match_id),
            Ok(false) => {}
            Err(e) if first_failure => tracing::warn!("délai du pick/ban du match {match_id} : {e:#} (suivants en debug)"),
            Err(e) => tracing::debug!("délai du pick/ban du match {match_id} : {e:#}"),
        }
    }
    Ok(applied)
}

/// Tâche `pickban-timeouts`.
pub async fn run_timeouts(ctx: JobCtx) -> anyhow::Result<()> {
    let Some(http) = ctx.http.clone() else { return Ok(()) };
    apply_timeouts(&ctx.db, &SerenityMessenger(http), ctx.now).await.map(drop)
}
