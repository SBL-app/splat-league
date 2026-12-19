use poise::serenity_prelude as serenity;
use splat_bot::{Data, Error, FAILURE, UNKNOWN_COMMAND, commands, read_bot_env};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();
    let env = read_bot_env(&std::env::vars().collect()).map_err(anyhow::Error::msg)?;
    let db = splat_db::connect(&env.database_url).await?;
    let gateway_ready = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let data =
        Data { db: db.clone(), version: env.version, site_url: env.site_url.clone(), gateway_ready: gateway_ready.clone() };

    // Un seul signal d'arrêt pour les tâches planifiées et la file d'événements.
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let events_stop = stop_rx.clone();
    let jobs_handle = std::sync::Arc::new(std::sync::Mutex::new(None));
    let jobs_slot = jobs_handle.clone();
    let framework = poise::Framework::builder()
        .options(poise::FrameworkOptions {
            commands: commands(),
            on_error: |err| Box::pin(on_error(err)),
            event_handler: |framework, event| Box::pin(on_event(framework, event)),
            ..Default::default()
        })
        .setup(|ctx, ready, _| {
            Box::pin(async move {
                tracing::info!("Connecté en tant que {}", ready.user.tag());
                // Le client est prêt : les tâches planifiées peuvent démarrer.
                let (db, http) = (data.db.clone(), Some(ctx.http.clone()));
                let slow = splat_bot::jobs::run(db.clone(), http.clone(), splat_bot::jobs::registry(), stop_rx.clone());
                let fast =
                    splat_bot::jobs::run_every(splat_bot::jobs::FAST_PERIOD, db, http, splat_bot::jobs::fast_registry(), stop_rx);
                *jobs_slot.lock().unwrap() = Some(tokio::spawn(async move {
                    tokio::join!(slow, fast);
                }));
                Ok(data)
            })
        })
        .build();
    let mut client = serenity::ClientBuilder::new(&env.token, serenity::GatewayIntents::GUILDS).framework(framework).await?;

    let handlers = splat_bot::event_registry(&db, client.http.clone(), &env.site_url);
    let events = tokio::spawn(splat_bot::events::run(db.clone(), handlers, events_stop));
    if let Some(url) = env.push_url {
        tokio::spawn(splat_bot::heartbeat::run(url, env.push_interval, gateway_ready, stop_tx.subscribe()));
    }

    let shards = client.shard_manager.clone();
    let signal_stop = stop_tx.clone();
    tokio::spawn(async move {
        shutdown_signal().await;
        tracing::info!("Signal reçu, arrêt.");
        let _ = signal_stop.send(true);
        shards.shutdown_all().await;
    });
    // Arrêt des jobs dès que le client revient (signal, Ok ou Err), puis on attend la tâche.
    let started = client.start().await;
    let _ = stop_tx.send(true);
    let jobs = jobs_handle.lock().unwrap().take();
    if let Some(jobs) = jobs {
        jobs.await?;
    }
    events.await?;
    db.close().await;
    started?;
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

/// Heartbeat (état de la passerelle) ; boutons et modales (`interactions`) ; commande enregistrée côté Discord mais inconnue de ce binaire (liste obsolète).
async fn on_event(framework: poise::FrameworkContext<'_, Data, Error>, event: &serenity::FullEvent) -> Result<(), Error> {
    // État de la passerelle pour le heartbeat : prêt au `ready`, puis suit les changements d'étape du shard.
    let ready = &framework.user_data.gateway_ready;
    match event {
        serenity::FullEvent::Ready { .. } => ready.store(true, std::sync::atomic::Ordering::Relaxed),
        serenity::FullEvent::ShardStageUpdate { event } => {
            ready.store(event.new == serenity::ConnectionStage::Connected, std::sync::atomic::Ordering::Relaxed)
        }
        _ => {}
    }
    let serenity::FullEvent::InteractionCreate { interaction } = event else { return Ok(()) };
    if let serenity::Interaction::Command(cmd) = interaction {
        if !framework.options.commands.iter().any(|c| c.name == cmd.data.name) {
            let msg = serenity::CreateInteractionResponseMessage::new().content(UNKNOWN_COMMAND).ephemeral(true);
            cmd.create_response(framework.serenity_context, serenity::CreateInteractionResponse::Message(msg)).await?;
        }
        return Ok(());
    }
    splat_bot::interactions::on_interaction(framework.serenity_context, &framework.user_data.db, interaction).await
}

async fn shutdown_signal() {
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("signal SIGTERM");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = term.recv() => {}
    }
}
