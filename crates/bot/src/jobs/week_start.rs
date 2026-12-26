//! Début de semaine (#86) : un fil privé par match dans `#matchs-de-la-semaine`, puis l'annonce des matchs.
//! `thread-members` (toutes les heures) ajoute aux fils de la semaine les joueurs arrivés depuis.

use std::future::Future;
use std::sync::atomic::{AtomicI64, Ordering};

use jiff::ZonedDateTime;
use jiff::tz::TimeZone;
use poise::serenity_prelude as serenity;
use splat_core::splatoon::stage_name;
use splat_db::admin::division_discord_target;
use splat_db::notices::team_target;
use splat_db::playoffs::bracket_state;
use splat_db::week_config::{WeekConfig, week_config};
use splat_db::week_start::{
    WeekMatch, WeekToAnnounce, current_match_threads, mark_week_announced, match_thread, match_thread_members,
    record_announcement, set_first_message, set_match_thread, week_announcement, week_matches, weeks_to_announce,
};
use splat_db::{Db, MapMode, SlotStatus, Ts, WeekKind};
use uuid::Uuid;

use super::JobCtx;
use crate::divisions::{GuildChannels, SerenityChannels, ensure_channels};
use crate::match_thread::first_message_buttons;
use crate::messages::{Message, SerenityMessenger, ThreadMessenger, UnknownMessage, neutralize, user_mention};

/// Fils privés en plus des messages ; les identifiants sont des snowflakes en texte (comme en base).
pub trait ThreadGateway: ThreadMessenger {
    /// Fil privé dans `channel_id`, où seul le staff peut inviter ; renvoie son identifiant.
    fn create_private_thread(&self, channel_id: &str, name: &str) -> impl Future<Output = anyhow::Result<String>> + Send;
    /// Sans effet si l'utilisateur est déjà membre ; erreur s'il n'est pas sur le serveur.
    fn add_member(&self, thread_id: &str, user_id: &str) -> impl Future<Output = anyhow::Result<()>> + Send;
    /// Sans effet si l'utilisateur n'est pas membre, ou si le fil n'existe plus.
    fn remove_member(&self, thread_id: &str, user_id: &str) -> impl Future<Output = anyhow::Result<()>> + Send;
}

fn site_url() -> String {
    std::env::var("SITE_URL").unwrap_or_default().trim_end_matches('/').to_string()
}

pub async fn run(ctx: JobCtx) -> anyhow::Result<()> {
    let Some(http) = ctx.http.clone() else { return Ok(()) };
    let channels = SerenityChannels(http.clone());
    announce_due(&ctx.db, &SerenityMessenger(http), &channels, &site_url(), ctx.now).await.map(|_| ())
}

pub async fn run_tournaments(ctx: JobCtx) -> anyhow::Result<()> {
    let Some(http) = ctx.http.clone() else { return Ok(()) };
    let channels = SerenityChannels(http.clone());
    announce_tournaments(&ctx.db, &SerenityMessenger(http), &channels, &site_url(), ctx.now).await.map(|_| ())
}

/// Heure (depuis l'époque) du dernier passage de `thread-members` : un passage par heure, le premier au démarrage.
static LAST_SYNC_HOUR: AtomicI64 = AtomicI64::new(-1);

pub async fn run_members(ctx: JobCtx) -> anyhow::Result<()> {
    let Some(http) = ctx.http.clone() else { return Ok(()) };
    let hour = ctx.now.as_second().div_euclid(3600);
    let previous = LAST_SYNC_HOUR.swap(hour, Ordering::Relaxed);
    if previous == hour {
        return Ok(());
    }
    let result = sync_members(&ctx.db, &SerenityMessenger(http), ctx.now).await;
    if result.is_err() {
        // Retenté au tour suivant, comme les autres tâches.
        LAST_SYNC_HOUR.store(previous, Ordering::Relaxed);
    }
    result.map(|_| ())
}

/// Annonce chaque semaine due, tournois exclus ([`announce_tournaments`]). Une semaine en échec n'empêche pas les autres ; renvoie le nombre de semaines annoncées.
pub async fn announce_due<G: ThreadGateway, C: GuildChannels>(
    db: &Db,
    gw: &G,
    channels: &C,
    site_url: &str,
    now: jiff::Timestamp,
) -> anyhow::Result<usize> {
    announce(db, gw, channels, site_url, now, false).await
}

/// Comme [`announce_due`], pour les tours de tournoi : à part, sur une boucle rapide, car le match suivant se joue tout de
/// suite. Les deux ne traitent jamais la même semaine, donc aucun fil en double.
pub async fn announce_tournaments<G: ThreadGateway, C: GuildChannels>(
    db: &Db,
    gw: &G,
    channels: &C,
    site_url: &str,
    now: jiff::Timestamp,
) -> anyhow::Result<usize> {
    announce(db, gw, channels, site_url, now, true).await
}

async fn announce<G: ThreadGateway, C: GuildChannels>(
    db: &Db,
    gw: &G,
    channels: &C,
    site_url: &str,
    now: jiff::Timestamp,
    tournaments: bool,
) -> anyhow::Result<usize> {
    let (mut done, mut failed) = (0, 0);
    for mut w in weeks_to_announce(db, now).await?.into_iter().filter(|w| w.tournament == tournaments) {
        let announced = async {
            if w.kind == WeekKind::Preseason {
                // Conteneur créé sans `division.created` : salons créés au premier besoin (#226).
                ensure_channels(db, channels, w.division_id).await?;
                w.weekly_channel_id =
                    division_discord_target(db, w.division_id).await?.and_then(|t| t.division.weekly_channel_id);
            }
            if w.tournament {
                w.round_title = bracket_state(db, w.division_id).await?.map(|s| s.bracket.round_title(w.index));
            }
            announce_week(db, gw, site_url, &w, now).await
        };
        match announced.await {
            Ok(true) => done += 1,
            Ok(false) => {}
            Err(e) => {
                tracing::warn!("semaine {} non annoncée : {e:#}", w.week_id);
                failed += 1;
            }
        }
    }
    if failed > 0 {
        anyhow::bail!("{failed} semaine(s) en échec");
    }
    Ok(done)
}

/// Longueur maximale d'un message d'annonce, en unités UTF-16. Sous la limite Discord (2 000) : une correction peut
/// ajouter une ligne ([`refresh_announcement`]).
const ANNOUNCEMENT_MAX: usize = 1800;

/// Ligne d'une annonce : un match, ou l'équipe au repos (`None`).
type Line = (Option<Uuid>, String);

/// Ordre choisi pour qu'un rejeu ne duplique rien : fils (enregistrés dès leur création), messages d'annonce (enregistrés
/// un par un avec les matchs qu'ils portent), puis `announced_at`. Un crash entre un envoi et son enregistrement peut
/// seulement redoubler ce message. Le report d'un match est annoncé dans son fil au moment de la décision
/// (`postponement.decided`, `match.deadline_applied`, #89), pas ici.
/// Semaine déjà annoncée : crée seulement les fils manquants et annonce ces matchs-là.
async fn announce_week<G: ThreadGateway>(
    db: &Db,
    gw: &G,
    site_url: &str,
    w: &WeekToAnnounce,
    now: jiff::Timestamp,
) -> anyhow::Result<bool> {
    let Some(channel) = &w.weekly_channel_id else {
        tracing::info!("division {} sans salon des matchs : annonce différée", w.division_id);
        return Ok(false);
    };
    let tz = TimeZone::get(&w.timezone).unwrap_or(TimeZone::UTC);
    let config = week_config(db, w.week_id).await?;
    for m in week_matches(db, w.week_id).await?.iter().filter(|m| m.thread_id.is_none()) {
        // Relu : ouvrir les fils précédents prend du temps, le match a pu être remplacé depuis.
        let Some(t) = match_thread(db, m.match_id).await?.filter(|t| t.thread_id.is_none()) else { continue };
        let mut first = Message {
            buttons: first_message_buttons(m.match_id, m.status, w.map_mode == MapMode::Imposed, m.postponable),
            ..Message::new(first_message(w, &week_dates(w, &tz), config.as_ref(), link(site_url, m.match_id)))
        };
        if w.tournament && w.index > 1 {
            // Le match se joue tout de suite : les capitaines sont mentionnés.
            for team in [t.team_a_id, t.team_b_id] {
                first.users.extend(team_target(db, team).await?.captains.into_iter().filter(|c| user_mention(c).is_some()));
            }
            let mentions: Vec<String> = first.users.iter().filter_map(|c| user_mention(c)).collect();
            first.content = format!("{} {}", mentions.join(" "), first.content).trim_start().to_string();
        }
        open_thread(db, gw, channel, m.match_id, None, &thread_name(m, w), &first).await?;
    }

    // Relus pour la même raison ; un match arrivé entre-temps, sans fil, attend le tour suivant.
    let matches = week_matches(db, w.week_id).await?;
    let mut lines: Vec<Line> = matches.iter().filter(|m| !m.announced).filter_map(|m| match_line(m, &tz)).collect();
    if !w.announced && w.rest_message_id.is_none() && !matches.is_empty() {
        lines.extend(w.rest.as_deref().map(rest_line));
    }
    // Un match de pré-saison qui manque à une semaine déjà annoncée vient d'un échange d'adversaires.
    let change = if w.announced && w.kind == WeekKind::Preseason { " : changement d'adversaires" } else { "" };
    let title = format!("**{}{change}** ({})", week_title(w), week_dates(w, &tz));
    for chunk in split_lines(&title, &lines) {
        let text: Vec<&str> = std::iter::once(title.as_str()).chain(chunk.iter().map(|l| l.1.as_str())).collect();
        let id = gw.post_message(channel, &Message::new(text.join("\n"))).await?;
        let ids: Vec<Uuid> = chunk.iter().filter_map(|l| l.0).collect();
        record_announcement(db, w.week_id, &ids, chunk.iter().any(|l| l.0.is_none()), &id).await?;
    }
    if !w.announced {
        mark_week_announced(db, w.week_id, now).await?;
    }
    Ok(true)
}

/// Récrit un message d'annonce d'après les matchs actuels de la semaine : ceux qui ont été remplacés en disparaissent.
/// Message supprimé à la main : rien.
pub(crate) async fn refresh_announcement<G: ThreadMessenger>(
    db: &Db,
    gw: &G,
    week_id: Uuid,
    message_id: &str,
) -> anyhow::Result<()> {
    let Some(w) = week_announcement(db, week_id).await? else { return Ok(()) };
    let Some(channel) = &w.weekly_channel_id else { return Ok(()) };
    let tz = TimeZone::get(&w.timezone).unwrap_or(TimeZone::UTC);
    let mut text = vec![format!("**{}** ({})", week_title(&w), week_dates(&w, &tz))];
    let matches = week_matches(db, week_id).await?;
    let here = |id: &Option<String>| id.as_deref() == Some(message_id);
    text.extend(matches.iter().filter(|m| here(&m.announcement_id)).filter_map(|m| Some(match_line(m, &tz)?.1)));
    if here(&w.rest_message_id) {
        text.extend(w.rest.as_deref().map(|t| rest_line(t).1));
    }
    text.push("- Des adversaires ont changé : les nouveaux matchs sont annoncés plus bas.".into());
    match gw.edit_message(channel, message_id, &Message::new(text.join("\n"))).await {
        Err(e) if e.is::<UnknownMessage>() => Ok(()),
        r => r,
    }
}

fn week_dates(w: &WeekToAnnounce, tz: &TimeZone) -> String {
    if w.tournament {
        return match w.index {
            1 => format!("début {}", at(&zoned(w.starts_at, tz))),
            _ => "le tour précédent est terminé, vous pouvez commencer".into(),
        };
    }
    format!("du {} au {}", day(&zoned(w.starts_at, tz)), day(&zoned(w.ends_at, tz)))
}

/// `None` tant que le match n'a pas de fil.
fn match_line(m: &WeekMatch, tz: &TimeZone) -> Option<Line> {
    let thread = m.thread_id.as_ref()?;
    let when = m.scheduled_at.map_or("à planifier".into(), |s| at(&zoned(s, tz)));
    Some((Some(m.match_id), format!("- **{}** – **{}** : {when} · <#{thread}>", neutralize(&m.team_a), neutralize(&m.team_b))))
}

fn rest_line(team: &str) -> Line {
    (None, format!("- Au repos : **{}**", neutralize(team)))
}

/// Lignes réparties en messages d'au plus [`ANNOUNCEMENT_MAX`], titre répété compris.
fn split_lines<'a>(title: &str, lines: &'a [Line]) -> Vec<&'a [Line]> {
    let size = |t: &str| t.encode_utf16().count() + 1;
    let (mut out, mut start, mut total) = (vec![], 0, size(title));
    for (i, l) in lines.iter().enumerate() {
        if i > start && total + size(&l.1) > ANNOUNCEMENT_MAX {
            out.push(&lines[start..i]);
            (start, total) = (i, size(title));
        }
        total += size(&l.1);
    }
    if start < lines.len() {
        out.push(&lines[start..]);
    }
    out
}

/// Ouvre le fil d'un match : fil enregistré dès sa création, membres, premier message, créneaux déjà
/// proposés. `existing` : fil créé par une tentative interrompue avant le premier message, repris tel quel.
pub(crate) async fn open_thread<G: ThreadGateway>(
    db: &Db,
    gw: &G,
    channel: &str,
    match_id: Uuid,
    existing: Option<String>,
    name: &str,
    first: &Message,
) -> anyhow::Result<String> {
    let thread = match existing {
        Some(t) => t,
        None => {
            let t = gw.create_private_thread(channel, name).await?;
            // Match remplacé entre-temps : ce fil reste vide, personne n'y a été ajouté.
            anyhow::ensure!(set_match_thread(db, match_id, &t).await?, "match {match_id} disparu ou déjà doté d'un fil");
            t
        }
    };
    add_members(db, gw, match_id, &thread).await?;
    let id = gw.post_message(&thread, first).await?;
    set_first_message(db, match_id, &id).await?;
    post_open_slots(db, gw, match_id).await;
    Ok(thread)
}

/// Créneaux proposés sur le site avant la création du fil : postés à la suite du premier message.
/// Un échec est journalisé (le fil existe déjà, la semaine ne doit pas être rejouée pour si peu).
async fn post_open_slots<G: ThreadGateway>(db: &Db, gw: &G, match_id: Uuid) {
    let slots = match splat_db::slots::match_slots(db, match_id).await {
        Ok(slots) => slots,
        Err(e) => return tracing::warn!("créneaux du match {match_id} illisibles : {e:#}"),
    };
    // `match_slots` va du plus récent au plus ancien : on poste dans l'ordre des propositions.
    for s in slots.iter().rev().filter(|s| s.status == SlotStatus::Open && s.discord_message_id.is_none()) {
        if let Err(e) = crate::slots::post_slot(db, gw, match_id, s.id).await {
            tracing::warn!("créneau {} non posté dans le fil : {e:#}", s.id);
        }
    }
}

/// Ajoute au fil les membres attendus. Un membre refusé (absent du serveur) est journalisé et ignoré.
async fn add_members<G: ThreadGateway>(db: &Db, gw: &G, match_id: Uuid, thread: &str) -> anyhow::Result<usize> {
    let mut added = 0;
    for user in match_thread_members(db, match_id).await? {
        match gw.add_member(thread, &user).await {
            Ok(()) => added += 1,
            Err(e) => tracing::warn!("utilisateur {user} non ajouté au fil {thread} : {e:#}"),
        }
    }
    Ok(added)
}

/// Rajoute tous les membres attendus aux fils des semaines en cours ; on ne retire personne.
/// Renvoie le nombre d'ajouts acceptés.
// ponytail: tout le monde est réinvité (appel idempotent côté Discord) : lister les membres d'un fil exige l'intent
// privilégié GUILD_MEMBERS. Si le volume gêne, mémoriser en base les membres déjà ajoutés.
pub async fn sync_members<G: ThreadGateway>(db: &Db, gw: &G, now: jiff::Timestamp) -> anyhow::Result<usize> {
    let mut added = 0;
    for (match_id, thread) in current_match_threads(db, now).await? {
        added += add_members(db, gw, match_id, &thread).await?;
    }
    Ok(added)
}

fn week_title(w: &WeekToAnnounce) -> String {
    match w.kind {
        _ if w.tournament => match &w.round_title {
            Some(t) => format!("Tour {} : {t}", w.index),
            None => format!("Tour {}", w.index),
        },
        WeekKind::Catchup => "Rattrapage".into(),
        WeekKind::Tiebreak => "Barrage".into(),
        WeekKind::Playoff => "Playoffs".into(),
        WeekKind::Preseason => format!("Pré-saison, semaine {}", w.index),
        _ => format!("Semaine {}", w.index),
    }
}

/// `<A> vs <B> — S<index>` (`— pré-saison S<index>`), 100 caractères au plus (limite Discord).
fn thread_name(m: &WeekMatch, w: &WeekToAnnounce) -> String {
    let week = match w.kind {
        _ if w.tournament => format!("tour {}", w.index),
        WeekKind::Preseason => format!("pré-saison S{}", w.index),
        _ => format!("S{}", w.index),
    };
    format!("{} vs {} — {week}", m.team_a, m.team_b).chars().take(100).collect()
}

fn link(site_url: &str, match_id: Uuid) -> Option<String> {
    (!site_url.is_empty()).then(|| format!("{site_url}/matchs/{match_id}"))
}

fn first_message(w: &WeekToAnnounce, dates: &str, config: Option<&WeekConfig>, link: Option<String>) -> String {
    let mut text = format!("**{}**, {dates}.\n{}", week_title(w), config_text(config));
    if w.tournament {
        text += "\nLe tour suivant commence quand tous les matchs de celui-ci sont joués : saisissez le score sans attendre.";
    }
    if let Some(url) = link {
        text += &format!("\nPage du match : {url}");
    }
    text
}

fn stage(id: &str) -> &str {
    stage_name(id).unwrap_or(id)
}

pub(crate) fn config_text(config: Option<&WeekConfig>) -> String {
    match config {
        None => "Configuration de jeu à venir.".into(),
        Some(WeekConfig::Imposed { games }) => {
            let games: Vec<String> = games.iter().map(|(n, m, s)| format!("{n}. {} — {}", m.name(), stage(s))).collect();
            format!("Cartes imposées :\n{}", games.join("\n"))
        }
        Some(WeekConfig::Pickban { game0_stage, bans_per_turn, games, .. }) => {
            let games: Vec<String> = games.iter().map(|(n, m)| format!("{n}. {}", m.name())).collect();
            format!(
                "Pick/ban, {bans_per_turn} ban(s) par tour ; manche 0 en Guerre de territoire sur {}.\nModes :\n{}",
                stage(game0_stage),
                games.join("\n")
            )
        }
    }
}

pub(crate) fn zoned(t: Ts, tz: &TimeZone) -> ZonedDateTime {
    t.to_jiff().to_zoned_datetime(tz.clone())
}

const WEEKDAYS: [&str; 7] = ["lundi", "mardi", "mercredi", "jeudi", "vendredi", "samedi", "dimanche"];
const MONTHS: [&str; 12] =
    ["janvier", "février", "mars", "avril", "mai", "juin", "juillet", "août", "septembre", "octobre", "novembre", "décembre"];

/// « lundi 4 janvier ».
pub(crate) fn day(z: &ZonedDateTime) -> String {
    let weekday = WEEKDAYS[z.weekday().to_monday_zero_offset() as usize];
    format!("{weekday} {} {}", z.day(), MONTHS[z.month() as usize - 1])
}

/// « lundi 4 janvier à 21h00 ».
pub(crate) fn at(z: &ZonedDateTime) -> String {
    format!("{} à {}h{:02}", day(z), z.hour(), z.minute())
}

impl ThreadGateway for SerenityMessenger {
    async fn create_private_thread(&self, channel_id: &str, name: &str) -> anyhow::Result<String> {
        let b = serenity::CreateThread::new(name)
            .kind(serenity::ChannelType::PrivateThread)
            .invitable(false)
            .auto_archive_duration(serenity::AutoArchiveDuration::OneWeek);
        Ok(serenity::ChannelId::new(channel_id.parse()?).create_thread(&self.0, b).await?.id.to_string())
    }
    async fn add_member(&self, thread_id: &str, user_id: &str) -> anyhow::Result<()> {
        let user = serenity::UserId::new(user_id.parse()?);
        serenity::ChannelId::new(thread_id.parse()?).add_thread_member(&self.0, user).await?;
        Ok(())
    }
    async fn remove_member(&self, thread_id: &str, user_id: &str) -> anyhow::Result<()> {
        let user = serenity::UserId::new(user_id.parse()?);
        match serenity::ChannelId::new(thread_id.parse()?).remove_thread_member(&self.0, user).await {
            Err(serenity::Error::Http(e)) if e.status_code().is_some_and(|s| s.as_u16() == 404) => Ok(()),
            r => Ok(r?),
        }
    }
}
