//! Catégorie et salons de chaque division (SPEC §11) : événements `division.created` et `division.renamed`.

use std::future::Future;
use std::sync::Arc;

use anyhow::Context as _;
use poise::serenity_prelude as serenity;
use splat_db::admin::{DivisionChannel, division_discord_target, set_division_channel};
use splat_db::bot_events::BotEventRow;
use splat_db::{Db, SeasonKind};
use uuid::Uuid;

use crate::events::Registry;

/// Les trois salons, dans l'ordre de création.
const CHANNELS: [(DivisionChannel, &str); 3] = [
    (DivisionChannel::Results, "résultats"),
    (DivisionChannel::Weekly, "matchs-de-la-semaine"),
    (DivisionChannel::Chat, "discussion"),
];

/// Seule porte vers l'API Discord pour ce ticket ; les identifiants sont des snowflakes en texte (comme en base).
pub trait GuildChannels: Send + Sync {
    fn create_category(&self, guild_id: &str, name: &str) -> impl Future<Output = anyhow::Result<String>> + Send;
    fn create_text(&self, guild_id: &str, category_id: &str, name: &str) -> impl Future<Output = anyhow::Result<String>> + Send;
    /// `false` seulement si Discord répond « introuvable » ; toute autre erreur remonte (l'événement sera rejoué).
    fn exists(&self, channel_id: &str) -> impl Future<Output = anyhow::Result<bool>> + Send;
    fn rename(&self, channel_id: &str, name: &str) -> impl Future<Output = anyhow::Result<()>> + Send;
}

/// `<saison> — <division>`, 100 caractères au plus (limite Discord).
pub fn category_name(season: &str, division: &str) -> String {
    format!("{season} — {division}").chars().take(100).collect()
}

fn division_id(ev: &BotEventRow) -> anyhow::Result<Uuid> {
    let id = ev.payload.get("division_id").and_then(|v| v.as_str()).context("payload sans division_id")?;
    Ok(id.parse()?)
}

/// Idempotent : chaque identifiant est enregistré dès sa création, un rejeu ne recrée que ce qui manque ou a été supprimé.
pub async fn handle_created<G: GuildChannels>(db: &Db, discord: &G, ev: &BotEventRow) -> anyhow::Result<()> {
    ensure_channels(db, discord, division_id(ev)?).await
}

/// Un appel à la fois : la file d'événements et `week-start` peuvent demander en même temps les salons de la pré-saison,
/// le second doit voir ceux du premier.
static ENSURING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Crée la catégorie et les salons qui manquent (aussi pour le conteneur de pré-saison, créé sans événement).
pub async fn ensure_channels<G: GuildChannels>(db: &Db, discord: &G, division: Uuid) -> anyhow::Result<()> {
    let _one_at_a_time = ENSURING.lock().await;
    let Some(t) = division_discord_target(db, division).await? else { return Ok(()) };
    let id = t.division.id;
    let known = |stored: &Option<String>| stored.clone();

    let mut category = known(&t.division.discord_category_id);
    if let Some(c) = &category
        && !discord.exists(c).await?
    {
        category = None;
    }
    let category = match category {
        Some(c) => c,
        None => {
            let c = discord.create_category(&t.guild_id, &category_name(&t.season_name, &t.division.name)).await?;
            set_division_channel(db, id, DivisionChannel::Category, &c).await?;
            c
        }
    };
    let stored = [&t.division.results_channel_id, &t.division.weekly_channel_id, &t.division.chat_channel_id];
    for ((column, name), stored) in CHANNELS.into_iter().zip(stored) {
        // Les matchs d'un tournoi s'enchaînent : il n'a pas de semaines.
        let tournament = t.season_kind == SeasonKind::Tournament && column == DivisionChannel::Weekly;
        let name = if tournament { "matchs-du-tournoi" } else { name };
        if let Some(ch) = stored
            && discord.exists(ch).await?
        {
            continue;
        }
        let ch = discord.create_text(&t.guild_id, &category, name).await?;
        set_division_channel(db, id, column, &ch).await?;
    }
    Ok(())
}

/// Renomme la catégorie ; sans catégorie connue ou existante, rien (`division.created` la créera avec le bon nom).
pub async fn handle_renamed<G: GuildChannels>(db: &Db, discord: &G, ev: &BotEventRow) -> anyhow::Result<()> {
    let Some(t) = division_discord_target(db, division_id(ev)?).await? else { return Ok(()) };
    if let Some(c) = &t.division.discord_category_id
        && discord.exists(c).await?
    {
        discord.rename(c, &category_name(&t.season_name, &t.division.name)).await?;
    }
    Ok(())
}

/// Câblage serenity : volontairement sans logique.
pub struct SerenityChannels(pub Arc<serenity::Http>);

fn channel_id(s: &str) -> anyhow::Result<serenity::ChannelId> {
    Ok(serenity::ChannelId::new(s.parse()?))
}

impl GuildChannels for SerenityChannels {
    async fn create_category(&self, guild_id: &str, name: &str) -> anyhow::Result<String> {
        let b = serenity::CreateChannel::new(name).kind(serenity::ChannelType::Category);
        Ok(serenity::GuildId::new(guild_id.parse()?).create_channel(&self.0, b).await?.id.to_string())
    }
    async fn create_text(&self, guild_id: &str, category_id: &str, name: &str) -> anyhow::Result<String> {
        let b = serenity::CreateChannel::new(name).kind(serenity::ChannelType::Text).category(channel_id(category_id)?);
        Ok(serenity::GuildId::new(guild_id.parse()?).create_channel(&self.0, b).await?.id.to_string())
    }
    async fn exists(&self, id: &str) -> anyhow::Result<bool> {
        match channel_id(id)?.to_channel(&self.0).await {
            Ok(_) => Ok(true),
            Err(serenity::Error::Http(e)) if e.status_code().is_some_and(|s| s.as_u16() == 404) => Ok(false),
            Err(e) => Err(e.into()),
        }
    }
    async fn rename(&self, id: &str, name: &str) -> anyhow::Result<()> {
        channel_id(id)?.edit(&self.0, serenity::EditChannel::new().name(name)).await?;
        Ok(())
    }
}

/// Enregistre les deux gestionnaires dans le registre de la file d'événements.
pub fn register<G: GuildChannels + 'static>(registry: &mut Registry, db: Db, discord: Arc<G>) {
    let (d1, g1) = (db.clone(), discord.clone());
    registry.insert(
        "division.created",
        Box::new(move |ev| {
            let (db, g) = (d1.clone(), g1.clone());
            Box::pin(async move { handle_created(&db, &*g, &ev).await })
        }),
    );
    registry.insert(
        "division.renamed",
        Box::new(move |ev| {
            let (db, g) = (db.clone(), discord.clone());
            Box::pin(async move { handle_renamed(&db, &*g, &ev).await })
        }),
    );
}
