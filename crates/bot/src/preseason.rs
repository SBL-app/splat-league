//! Semaines de pré-saison (#225) : fil d'un match remplacé, nouvelle échéance des matchs libres, minimum de
//! matchs hors d'atteinte. L'ouverture des fils et l'annonce d'une semaine publiée sont dans `jobs::week_start`.

use std::sync::Arc;

use anyhow::Context as _;
use jiff::tz::TimeZone;
use splat_db::MatchStatus;
use splat_db::bot_events::{BotEventRow, event_message, set_event_message};
use splat_db::notices::{team_notice, team_target};
use splat_db::preseason_challenges::free_match_notice;
use splat_db::week_start::members_to_remove;
use uuid::Uuid;

use crate::announcements::{Env, notify_captains, notify_staff_at, payload_id, register_all};
use crate::events::Registry;
use crate::jobs::week_start::{ThreadGateway, day, refresh_announcement, zoned};
use crate::messages::{Message, neutralize};

const REPLACED: &str = "Les adversaires de la semaine ont changé : ce match n'aura pas lieu, ce fil ne sert plus. \
                        Les nouveaux matchs sont annoncés dans #matchs-de-la-semaine.";

/// `match.replaced` `{week_id, thread_id, announcement_ids, team_a_id, team_b_id}` : adversaires échangés après
/// publication. Les annonces d'origine sont corrigées. Le fil est gardé pour le staff, les joueurs connus des deux équipes
/// en sont retirés. Leur nouveau match reçoit son propre fil (`week-start`).
///
/// Le bot ne peut pas lister les membres réels d'un fil (intent privilégié `GUILD_MEMBERS`) : une personne invitée à la
/// main, hors de ces équipes, y reste.
pub async fn handle_replaced<M: ThreadGateway>(env: &Env<M>, ev: &BotEventRow) -> anyhow::Result<()> {
    let week = payload_id(ev, "week_id")?;
    let teams = [payload_id(ev, "team_a_id")?, payload_id(ev, "team_b_id")?];
    if let Some(thread) = ev.payload.get("thread_id").and_then(|v| v.as_str()) {
        close_thread(env, ev, week, thread, &teams).await?;
    }
    let announcements = ev.payload.get("announcement_ids").and_then(|v| v.as_array()).context("payload sans announcement_ids")?;
    for id in announcements.iter().filter_map(|v| v.as_str()) {
        refresh_announcement(&env.db, &env.discord, week, id).await?;
    }
    Ok(())
}

async fn close_thread<M: ThreadGateway>(
    env: &Env<M>,
    ev: &BotEventRow,
    week: Uuid,
    thread: &str,
    teams: &[Uuid],
) -> anyhow::Result<()> {
    // Avant les retraits : écrire désarchive le fil, et Discord refuse de retirer un membre d'un fil archivé. Au mieux :
    // un échec (fil supprimé à la main) n'empêche pas les retraits.
    if event_message(&env.db, ev.id).await?.is_none() {
        match env.discord.post_message(thread, &Message::new(REPLACED)).await {
            Ok(id) => set_event_message(&env.db, ev.id, &id).await?,
            Err(e) => tracing::warn!("fil {thread} : avis de remplacement non posté : {e:#}"),
        }
    }
    let mut failed = 0;
    for user in members_to_remove(&env.db, week, teams).await? {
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

/// `preseason.minimum_unreachable` `{season_id, season_team_id, played, min, over}` : les matchs restants ne
/// suffisent plus pour atteindre le minimum. Le staff, puis les capitaines en message privé, sans un mot du seeding, de
/// l'Elo ni d'un brouillon : ni donc de `played`, qui dépend du seeding.
pub async fn handle_minimum_unreachable<M: ThreadGateway>(env: &Env<M>, ev: &BotEventRow) -> anyhow::Result<()> {
    let (season, team) = (payload_id(ev, "season_id")?, payload_id(ev, "season_team_id")?);
    let number = |k: &str| ev.payload.get(k).and_then(|v| v.as_i64()).with_context(|| format!("payload sans {k}"));
    let (played, min) = (number("played")?, number("min")?);
    let over = ev.payload.get("over").and_then(|v| v.as_bool()).context("payload sans over")?;
    let Some(n) = team_notice(&env.db, team).await? else { return Ok(()) };
    let fact = format!(
        "**{}** ne peut plus atteindre le minimum de {min} match(s) de pré-saison avec les matchs qui lui restent.",
        neutralize(&n.name)
    );
    let (staff, captains) = if over {
        (
            "La pré-saison est terminée : à vous de forcer ou non son éligibilité.",
            "La pré-saison est terminée : le staff décidera de la suite.".to_string(),
        )
    } else {
        let link = env.link(&format!("/mon-equipe/inscription/{team}#matchs-libres")).map(|l| format!(" : {l}"));
        (
            "Elle peut encore convenir d'un match libre ; sinon, à vous de forcer ou non son éligibilité.",
            format!(
                "Vous pouvez encore convenir d'un match libre, à jouer avant la fin de la pré-saison{}",
                link.unwrap_or(".".into())
            ),
        )
    };
    let path = format!("/admin/saisons/{season}/placement");
    notify_staff_at(env, n.organization_id, None, &format!("{fact} Matchs comptés : {played}. {staff}"), &path).await?;
    let to = team_target(&env.db, team).await?.captains;
    notify_captains(env, None, &to, &format!("{fact} {captains}")).await;
    Ok(())
}

pub fn register<M: ThreadGateway + 'static>(registry: &mut Registry, env: Arc<Env<M>>) {
    register_all!(registry, env,
        "match.replaced" => handle_replaced,
        "preseason.deadline_changed" => handle_deadline_changed,
        "preseason.minimum_unreachable" => handle_minimum_unreachable,
    );
}
