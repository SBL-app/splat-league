//! Bot Discord : commandes slash, réponses éphémères.

pub mod commandes;

use std::collections::HashMap;

use poise::serenity_prelude as serenity;
use splat_db::Db;

pub mod announcements;
pub mod challenges;
pub mod divisions;
pub mod events;
pub mod heartbeat;
pub mod interactions;
pub mod jobs;
pub mod match_thread;
pub mod messages;
pub mod pickban;
pub mod postponements;
pub mod preseason;
pub mod scores;
pub mod slots;

/// Registre de la file d'événements tel qu'en production : un gestionnaire pour chaque `splat_db::bot_events::KINDS`.
pub fn event_registry(db: &Db, http: std::sync::Arc<serenity::Http>, site_url: &str) -> events::Registry {
    let mut handlers = events::Registry::new();
    let channels = std::sync::Arc::new(divisions::SerenityChannels(http.clone()));
    divisions::register(&mut handlers, db.clone(), channels.clone());
    let env = announcements::Env { db: db.clone(), discord: messages::SerenityMessenger(http), site_url: site_url.to_string() };
    let env = std::sync::Arc::new(env);
    announcements::register(&mut handlers, env.clone());
    // Après `announcements` : prend le relais de `match.result_final` (nettoyage du fil, puis l'annonce).
    scores::register(&mut handlers, env.clone());
    postponements::register(&mut handlers, env.clone());
    slots::register(&mut handlers, env.clone());
    preseason::register(&mut handlers, env.clone());
    challenges::register(&mut handlers, env, channels);
    handlers
}

pub struct Data {
    pub db: Db,
    pub version: String,
    /// URL du site (`SITE_URL`), vide si non configurée : les réponses omettent alors les liens.
    pub site_url: String,
}
pub type Error = anyhow::Error;
pub type Context<'a> = poise::Context<'a, Data, Error>;

pub const NOT_CONFIGURED: &str = "Ce serveur n'est pas configuré pour la ligue.";
pub const UNKNOWN_COMMAND: &str = "Commande inconnue.";
pub const FAILURE: &str = "Une erreur est survenue.";

pub fn commands() -> Vec<poise::Command<Data, Error>> {
    vec![statut(), commandes::inscription(), commandes::pseudo(), commandes::equipe(), commandes::classement()]
}

pub async fn status_reply(db: &Db, guild_id: &str, version: &str) -> splat_db::Result<String> {
    Ok(match splat_db::standings::organization_by_guild_id(db, guild_id).await? {
        Some(org) => format!("Organisation : {}\nVersion du bot : {version}", org.name),
        None => NOT_CONFIGURED.into(),
    })
}

/// Affiche l'organisation du serveur et la version du bot
#[poise::command(slash_command)]
pub async fn statut(ctx: Context<'_>) -> Result<(), Error> {
    let data = ctx.data();
    let content = match ctx.guild_id() {
        Some(g) => status_reply(&data.db, &g.to_string(), &data.version).await?,
        None => NOT_CONFIGURED.into(),
    };
    ctx.send(poise::CreateReply::default().content(content).ephemeral(true)).await?;
    Ok(())
}

/// Variables d'environnement requises ; le message nomme chaque variable manquante.
pub fn require(source: &HashMap<String, String>, names: &[&str]) -> Result<Vec<String>, String> {
    let missing: Vec<_> = names.iter().copied().filter(|n| source.get(*n).is_none_or(|v| v.is_empty())).collect();
    if !missing.is_empty() {
        return Err(format!("Variable d'environnement manquante : {}", missing.join(", ")));
    }
    Ok(names.iter().map(|n| source[*n].clone()).collect())
}

pub struct BotEnv {
    pub token: String,
    pub database_url: String,
    pub version: String,
    pub site_url: String,
    /// `UPTIME_KUMA_PUSH_URL` : sans elle, aucun heartbeat.
    pub push_url: Option<String>,
    /// `UPTIME_KUMA_PUSH_INTERVAL` en secondes, défaut 60.
    pub push_interval: std::time::Duration,
}

/// Variables du bot en marche : jamais DISCORD_GUILD_ID (réservée à register-commands).
/// DISCORD_CLIENT_ID est exigée pour garder la même configuration que register-commands.
pub fn read_bot_env(source: &HashMap<String, String>) -> Result<BotEnv, String> {
    let vars = require(source, &["DISCORD_TOKEN", "DISCORD_CLIENT_ID", "DATABASE_URL"])?;
    let version = source.get("APP_VERSION").filter(|v| !v.is_empty()).cloned().unwrap_or_else(|| "dev".into());
    let site_url = source.get("SITE_URL").map(|v| v.trim_end_matches('/').to_string()).unwrap_or_default();
    let push_url = source.get("UPTIME_KUMA_PUSH_URL").filter(|v| !v.is_empty()).cloned();
    let push_interval = match source.get("UPTIME_KUMA_PUSH_INTERVAL").filter(|v| !v.is_empty()) {
        None => 60,
        Some(v) => {
            v.parse().ok().filter(|&s: &u64| s > 0).ok_or("Variable d'environnement UPTIME_KUMA_PUSH_INTERVAL invalide")?
        }
    };
    Ok(BotEnv {
        token: vars[0].clone(),
        database_url: vars[2].clone(),
        version,
        site_url,
        push_url,
        push_interval: std::time::Duration::from_secs(push_interval),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegisterMode {
    Register,
    ClearGlobal,
    ClearGuild,
}

pub const USAGE: &str = "Usage : register-commands [--clear-global | --clear-guild] (options exclusives)";

pub fn parse_mode(args: &[String]) -> Result<RegisterMode, &'static str> {
    match args {
        [] => Ok(RegisterMode::Register),
        [a] if a == "--clear-global" => Ok(RegisterMode::ClearGlobal),
        [a] if a == "--clear-guild" => Ok(RegisterMode::ClearGuild),
        _ => Err(USAGE),
    }
}

/// Applique le mode : liste du serveur remplacée (ou vidée), ou liste globale vidée. Renvoie la ligne de journal.
pub async fn run_registration(
    http: &serenity::Http,
    mode: RegisterMode,
    guild: Option<serenity::GuildId>,
) -> Result<String, Error> {
    if mode == RegisterMode::ClearGlobal {
        serenity::Command::set_global_commands(http, vec![]).await?;
        return Ok("Commandes globales remplacées par une liste vide.".into());
    }
    let guild = guild.ok_or_else(|| anyhow::anyhow!("Variable d'environnement manquante : DISCORD_GUILD_ID"))?;
    if mode == RegisterMode::ClearGuild {
        guild.set_commands(http, vec![]).await?;
        return Ok(format!("Commandes du serveur {guild} vidées."));
    }
    let cmds = commands();
    guild.set_commands(http, poise::builtins::create_application_commands(&cmds)).await?;
    let names: Vec<_> = cmds.iter().map(|c| format!("/{}", c.name)).collect();
    Ok(format!("Commandes du serveur {guild} remplacées par : {}.", names.join(", ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn variable_manquante_nommee_et_version_par_defaut() {
        let full = [("DISCORD_TOKEN", "t"), ("DISCORD_CLIENT_ID", "c"), ("DATABASE_URL", "u")];
        let mut e = env(&full);
        e.insert("DATABASE_URL".into(), String::new());
        assert!(read_bot_env(&e).err().unwrap().contains("DATABASE_URL"));
        assert!(read_bot_env(&env(&full[1..])).err().unwrap().contains("DISCORD_TOKEN"));
        assert_eq!(read_bot_env(&env(&full)).unwrap().version, "dev");
        let mut e = env(&full);
        e.insert("APP_VERSION".into(), "1.0".into());
        assert_eq!(read_bot_env(&e).unwrap().version, "1.0");
    }

    #[test]
    fn variables_du_heartbeat() {
        let full = [("DISCORD_TOKEN", "t"), ("DISCORD_CLIENT_ID", "c"), ("DATABASE_URL", "u")];
        let e = read_bot_env(&env(&full)).unwrap();
        assert_eq!((e.push_url, e.push_interval.as_secs()), (None, 60));
        let mut e = env(&full);
        e.insert("UPTIME_KUMA_PUSH_URL".into(), "http://kuma/push".into());
        e.insert("UPTIME_KUMA_PUSH_INTERVAL".into(), "30".into());
        let e = read_bot_env(&e).unwrap();
        assert_eq!((e.push_url.as_deref(), e.push_interval.as_secs()), (Some("http://kuma/push"), 30));
        for bad in ["0", "abc"] {
            let mut e = env(&full);
            e.insert("UPTIME_KUMA_PUSH_INTERVAL".into(), bad.into());
            assert!(read_bot_env(&e).err().unwrap().contains("UPTIME_KUMA_PUSH_INTERVAL"));
        }
    }

    #[test]
    fn modes_d_enregistrement() {
        let m = |a: &[&str]| parse_mode(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(m(&[]), Ok(RegisterMode::Register));
        assert_eq!(m(&["--clear-global"]), Ok(RegisterMode::ClearGlobal));
        assert_eq!(m(&["--clear-guild"]), Ok(RegisterMode::ClearGuild));
        assert_eq!(m(&["--clear-global", "--clear-guild"]), Err(USAGE));
        assert_eq!(m(&["--autre"]), Err(USAGE));
    }

    #[test]
    fn definitions_des_commandes() {
        let cmds = commands();
        assert_eq!(poise::builtins::create_application_commands(&cmds).len(), 5);
        let names: Vec<_> = cmds.iter().map(|c| &*c.name).collect();
        assert_eq!(names, ["statut", "inscription", "pseudo", "equipe", "classement"]);
        assert_eq!(cmds[0].description.as_deref(), Some("Affiche l'organisation du serveur et la version du bot"));
    }
}
