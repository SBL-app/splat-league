//! Remplace la liste des commandes du serveur DISCORD_GUILD_ID, ou vide une liste (`--clear-global`, `--clear-guild`).

use poise::serenity_prelude as serenity;
use splat_bot::{RegisterMode, parse_mode, require, run_registration};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mode = parse_mode(&args).map_err(anyhow::Error::msg)?;
    let mut names = vec!["DISCORD_TOKEN", "DISCORD_CLIENT_ID"];
    if mode != RegisterMode::ClearGlobal {
        names.push("DISCORD_GUILD_ID");
    }
    let vars = require(&std::env::vars().collect(), &names).map_err(anyhow::Error::msg)?;
    let http = serenity::Http::new(&vars[0]);
    http.set_application_id(serenity::ApplicationId::new(vars[1].parse()?));
    let guild = vars.get(2).map(|g| g.parse().map(serenity::GuildId::new)).transpose()?;
    println!("{}", run_registration(&http, mode, guild).await?);
    Ok(())
}
