use poise::serenity_prelude as serenity;
use splat_bot::{Data, Error, FAILURE, UNKNOWN_COMMAND, commands, read_bot_env};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();
    let env = read_bot_env(&std::env::vars().collect()).map_err(anyhow::Error::msg)?;
    let db = splat_db::connect(&env.database_url).await?;
    let data = Data { db: db.clone(), version: env.version };

    let framework = poise::Framework::builder()
        .options(poise::FrameworkOptions {
            commands: commands(),
            on_error: |err| Box::pin(on_error(err)),
            event_handler: |framework, event| Box::pin(unknown_command(framework, event)),
            ..Default::default()
        })
        .setup(|_, ready, _| {
            Box::pin(async move {
                tracing::info!("Connecté en tant que {}", ready.user.tag());
                Ok(data)
            })
        })
        .build();
    let mut client = serenity::ClientBuilder::new(&env.token, serenity::GatewayIntents::GUILDS).framework(framework).await?;

    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let mut handlers = splat_bot::events::Registry::new();
    let discord = std::sync::Arc::new(splat_bot::divisions::SerenityChannels(client.http.clone()));
    splat_bot::divisions::register(&mut handlers, db.clone(), discord);
    let events = tokio::spawn(splat_bot::events::run(db.clone(), handlers, stop_rx));

    let shards = client.shard_manager.clone();
    tokio::spawn(async move {
        shutdown_signal().await;
        tracing::info!("Signal reçu, arrêt.");
        let _ = stop_tx.send(true);
        shards.shutdown_all().await;
    });
    client.start().await?;
    events.await?;
    db.close().await;
    Ok(())
}

async fn on_error(err: poise::FrameworkError<'_, Data, Error>) {
    match err {
        poise::FrameworkError::Command { error, ctx, .. } => {
            tracing::error!("Erreur dans /{} : {error:#}", ctx.command().name);
            let reply = poise::CreateReply::default().content(FAILURE).ephemeral(true);
            if let Err(e) = ctx.send(reply).await {
                tracing::warn!("réponse d'erreur impossible : {e}");
            }
        }
        other => {
            if let Err(e) = poise::builtins::on_error(other).await {
                tracing::error!("Erreur du framework : {e}");
            }
        }
    }
}

/// Commande enregistrée côté Discord mais inconnue de ce binaire (liste obsolète).
async fn unknown_command(framework: poise::FrameworkContext<'_, Data, Error>, event: &serenity::FullEvent) -> Result<(), Error> {
    if let serenity::FullEvent::InteractionCreate { interaction: serenity::Interaction::Command(cmd) } = event
        && !framework.options.commands.iter().any(|c| c.name == cmd.data.name)
    {
        let msg = serenity::CreateInteractionResponseMessage::new().content(UNKNOWN_COMMAND).ephemeral(true);
        cmd.create_response(framework.serenity_context, serenity::CreateInteractionResponse::Message(msg)).await?;
    }
    Ok(())
}

async fn shutdown_signal() {
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("signal SIGTERM");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = term.recv() => {}
    }
}
