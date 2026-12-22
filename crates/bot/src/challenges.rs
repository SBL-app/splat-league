//! Matchs libres de pré-saison (#226) : `challenge.created` prévient l'équipe défiée, `challenge.accepted` ouvre le fil.

use std::sync::Arc;

use anyhow::Context as _;
use jiff::tz::TimeZone;
use splat_db::bot_events::{BotEventRow, event_message, set_event_message};
use splat_db::notices::team_target;
use splat_db::preseason_challenges::{challenge_notice, free_match_notice};
use splat_db::week_config::week_config;
use splat_db::{ChallengeStatus, MatchStatus};

use crate::announcements::{Env, notify_captains, payload_id};
use crate::divisions::{GuildChannels, ensure_channels};
use crate::events::Registry;
use crate::jobs::week_start::{ThreadGateway, config_text, day, open_thread, zoned};
use crate::match_thread::first_message_buttons;
use crate::messages::{Message, Messenger, neutralize};

/// Valeur de `bot_events.discord_message_id` après un message privé (son identifiant n'est pas connu).
const DM_SENT: &str = "dm";

/// `challenge.created` `{challenge_id}` : message privé aux capitaines de l'équipe défiée (jamais dans un fil : il
/// contient une autre équipe). Rien si le défi n'est plus en attente, ni si l'équipe a déjà reçu un message pour un défi
/// annulé puis relancé. L'envoi réussi est noté sur l'événement : lui seul compte pour ce silence.
pub async fn handle_created<M: Messenger>(env: &Env<M>, ev: &BotEventRow) -> anyhow::Result<()> {
    let Some(c) = challenge_notice(&env.db, payload_id(ev, "challenge_id")?).await? else { return Ok(()) };
    if c.status != ChallengeStatus::Pending || c.already_notified || event_message(&env.db, ev.id).await?.is_some() {
        return Ok(());
    }
    let mut text = format!(
        "**{}** défie **{}** pour un match libre de pré-saison. Un capitaine peut accepter ou refuser depuis la page de l'équipe.",
        neutralize(&c.challenger),
        neutralize(&c.challenged)
    );
    if let Some(url) = env.link(&format!("/mon-equipe/inscription/{}#matchs-libres", c.challenged_id)) {
        text += &format!("\n{url}");
    }
    let captains = team_target(&env.db, c.challenged_id).await?.captains;
    if notify_captains(env, None, &captains, &text).await {
        set_event_message(&env.db, ev.id, DM_SENT).await?;
    }
    Ok(())
}

/// `challenge.accepted` `{match_id}` : fil privé du match, puis annonce dans `#matchs-de-la-semaine` de la pré-saison
/// (salons créés au besoin). Rejeu : fil, premier message et annonce déjà enregistrés en base ne sont pas refaits (au moins
/// une fois : un crash entre l'appel Discord et l'enregistrement peut en doubler un). Sans salons possibles, l'événement
/// échoue puis est abandonné à `MAX_ATTEMPTS` : le match reste jouable sur le site, sans fil.
pub async fn handle_accepted<M: ThreadGateway, C: GuildChannels>(
    env: &Env<M>,
    channels: &C,
    ev: &BotEventRow,
) -> anyhow::Result<()> {
    let match_id = payload_id(ev, "match_id")?;
    let Some(mut m) = free_match_notice(&env.db, match_id).await? else { return Ok(()) };
    if !matches!(m.status, MatchStatus::Unscheduled | MatchStatus::Scheduled) {
        return Ok(());
    }
    if m.weekly_channel_id.is_none() {
        ensure_channels(&env.db, channels, m.division_id)
            .await
            .context("salons de la pré-saison impossibles à créer : match libre sans fil")?;
        m.weekly_channel_id = free_match_notice(&env.db, match_id).await?.and_then(|m| m.weekly_channel_id);
    }
    let Some(channel) = &m.weekly_channel_id else { anyhow::bail!("la pré-saison n'a pas de salon #matchs-de-la-semaine") };
    let thread = match (&m.thread_id, &m.first_message_id) {
        (Some(t), Some(_)) => t.clone(),
        (existing, _) => {
            let tz = TimeZone::get(&m.timezone).unwrap_or(TimeZone::UTC);
            let config = week_config(&env.db, m.week_id).await?;
            let mut text = format!(
                "**Match libre de pré-saison**, à jouer au plus tard le {}.\n{}",
                day(&zoned(m.ends_at, &tz)),
                config_text(config.as_ref())
            );
            if let Some(url) = env.link(&format!("/matchs/{match_id}")) {
                text += &format!("\nPage du match : {url}");
            }
            // Pré-saison : toujours en cartes imposées, jamais de report.
            let first = Message { buttons: first_message_buttons(match_id, m.status, true, false), ..Message::new(text) };
            let name: String = format!("{} vs {} — match libre", m.team_a, m.team_b).chars().take(100).collect();
            open_thread(&env.db, &env.discord, channel, match_id, existing.clone(), &name, &first).await?
        }
    };
    if event_message(&env.db, ev.id).await?.is_none() {
        let text = format!(
            "**Match libre de pré-saison** : **{}** – **{}** · <#{thread}>",
            neutralize(&m.team_a),
            neutralize(&m.team_b)
        );
        let id = env.discord.post_message(channel, &Message::new(text)).await?;
        set_event_message(&env.db, ev.id, &id).await?;
    }
    Ok(())
}

pub fn register<M: ThreadGateway + 'static, C: GuildChannels + 'static>(
    registry: &mut Registry,
    env: Arc<Env<M>>,
    channels: Arc<C>,
) {
    let e = env.clone();
    registry.insert(
        "challenge.created",
        Box::new(move |ev| {
            let env = e.clone();
            Box::pin(async move { handle_created(&env, &ev).await })
        }),
    );
    registry.insert(
        "challenge.accepted",
        Box::new(move |ev| {
            let (env, channels) = (env.clone(), channels.clone());
            Box::pin(async move { handle_accepted(&env, &*channels, &ev).await })
        }),
    );
}
