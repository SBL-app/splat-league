use anyhow::Context;
use splat_web::{AppState, Config, router};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // `splat-web healthcheck` : sonde du HEALTHCHECK Docker (l'image n'a ni curl ni wget).
    if std::env::args().nth(1).as_deref() == Some("healthcheck") {
        return healthcheck().await;
    }
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();
    // Une variable manquante fait échouer le démarrage.
    let config = Config::from_env().map_err(anyhow::Error::msg)?;
    let db = splat_db::connect(&config.database_url).await.context("connexion à la base")?;
    let listener = tokio::net::TcpListener::bind(("0.0.0.0", config.port)).await?;
    tracing::info!("web à l'écoute sur {}", listener.local_addr()?);
    axum::serve(listener, router(AppState::new(db, config))).with_graceful_shutdown(shutdown()).await?;
    Ok(())
}

async fn shutdown() {
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("signal SIGTERM");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = term.recv() => {}
    }
}

/// Sort en erreur (code non nul) si `GET /healthz` ne répond pas 200 sur le port local.
async fn healthcheck() -> anyhow::Result<()> {
    let port = std::env::var("PORT").unwrap_or_else(|_| "3000".into());
    let client = reqwest::Client::builder().timeout(std::time::Duration::from_secs(3)).build()?;
    let status = client.get(format!("http://127.0.0.1:{port}/healthz")).send().await?.status();
    anyhow::ensure!(status == reqwest::StatusCode::OK, "/healthz a répondu {status}");
    Ok(())
}
