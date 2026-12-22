//! Semaines de pré-saison (#225) : fil d'un match remplacé, nouvelle échéance des matchs libres. L'ouverture des fils et
//! l'annonce d'une semaine publiée sont dans `jobs::week_start`.

use std::sync::Arc;

use anyhow::Context as _;
use jiff::tz::TimeZone;
use splat_db::MatchStatus;
use splat_db::bot_events::{BotEventRow, event_message, set_event_message};
use splat_db::preseason_challenges::free_match_notice;
use splat_db::week_start::all_time_members;

use crate::announcements::{Env, payload_id, register_all};
use crate::events::Registry;
use crate::jobs::week_start::{ThreadGateway, day, zoned};
use crate::messages::Message;

const REPLACED: &str = "Les adversaires de la semaine ont changé : ce match n'aura pas lieu, ce fil ne sert plus. \
                        Les nouveaux matchs sont annoncés dans #matchs-de-la-semaine.";

/// `match.replaced` `{thread_id, team_a_id, team_b_id}` : adversaires échangés après publication. Le fil est gardé pour le staff,
/// tous les joueurs des deux équipes en sont retirés. Leur nouveau match reçoit son propre fil (`week-start`).
pub async fn handle_replaced<M: ThreadGateway>(env: &Env<M>, ev: &BotEventRow) -> anyhow::Result<()> {
    let thread = ev.payload.get("thread_id").and_then(|v| v.as_str()).context("payload sans thread_id")?;
    let teams = [payload_id(ev, "team_a_id")?, payload_id(ev, "team_b_id")?];
    // Avant les retraits : écrire désarchive le fil, et Discord refuse de retirer un membre d'un fil archivé. Au mieux :
    // un échec (fil supprimé à la main) n'empêche pas les retraits.
    if event_message(&env.db, ev.id).await?.is_none() {
        match env.discord.post_message(thread, &Message::new(REPLACED)).await {
            Ok(id) => set_event_message(&env.db, ev.id, &id).await?,
            Err(e) => tracing::warn!("fil {thread} : avis de remplacement non posté : {e:#}"),
        }
    }
    let mut failed = 0;
    for user in all_time_members(&env.db, &teams).await? {
        if let Err(e) = env.discord.remove_member(thread, &user).await {
            tracing::warn!("utilisateur {user} non retiré du fil {thread} : {e:#}");
            failed += 1;
        }
    }
    anyhow::ensure!(failed == 0, "{failed} joueur(s) non retiré(s) du fil {thread}");
    Ok(())
}

/// `preseason.deadline_changed` `{match_id}` : la durée de la pré-saison a changé, donc l'échéance écrite dans le fil du
/// match libre aussi. Rien si le match n'est plus à jouer.
pub async fn handle_deadline_changed<M: ThreadGateway>(env: &Env<M>, ev: &BotEventRow) -> anyhow::Result<()> {
    let Some(m) = free_match_notice(&env.db, payload_id(ev, "match_id")?).await? else { return Ok(()) };
    let Some(thread) = &m.thread_id else { return Ok(()) };
    if !matches!(m.status, MatchStatus::Unscheduled | MatchStatus::Scheduled) || event_message(&env.db, ev.id).await?.is_some() {
        return Ok(());
    }
    let tz = TimeZone::get(&m.timezone).unwrap_or(TimeZone::UTC);
    let text =
        format!("La durée de la pré-saison a changé : ce match est à jouer au plus tard le {}.", day(&zoned(m.ends_at, &tz)));
    let id = env.discord.post_message(thread, &Message::new(text)).await?;
    set_event_message(&env.db, ev.id, &id).await?;
    Ok(())
}

pub fn register<M: ThreadGateway + 'static>(registry: &mut Registry, env: Arc<Env<M>>) {
    register_all!(registry, env,
        "match.replaced" => handle_replaced,
        "preseason.deadline_changed" => handle_deadline_changed,
    );
}
