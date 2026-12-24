use std::collections::HashMap;

use splat_db::crypto::parse_key;
use splat_worker::splatnet::{Endpoints, NxapiClient, NxapiCredentials};
use splat_worker::{CYCLE, CycleOutcome, run_import_cycle};

struct WorkerEnv {
    database_url: String,
    key: Vec<u8>,
    credentials: NxapiCredentials,
    user_agent: String,
}

fn read_worker_env(source: &HashMap<String, String>) -> Result<WorkerEnv, String> {
    let get = |name: &str| {
        let value = source.get(name).map(|v| v.trim()).filter(|v| !v.is_empty());
        value.map(String::from).ok_or_else(|| format!("Variable d'environnement {name} manquante"))
    };
    let version = get("APP_VERSION").unwrap_or_else(|_| "dev".into());
    Ok(WorkerEnv {
        database_url: get("DATABASE_URL")?,
        key: parse_key(&get("NINTENDO_TOKEN_KEY")?)
            .map_err(|_| "Variable d'environnement NINTENDO_TOKEN_KEY invalide (32 octets en base64 ou hexadécimal)")?,
        credentials: NxapiCredentials {
            client_id: get("NXAPI_CLIENT_ID")?,
            client_secret: get("NXAPI_CLIENT_SECRET")?,
            client_version: get("NXAPI_CLIENT_VERSION")?,
        },
        // Nom, version et moyen de contact : exigés par les conditions de nxapi.
        user_agent: format!("splat-league/{version} (+{})", get("SITE_URL")?),
    })
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();
    let env = read_worker_env(&std::env::vars().collect()).map_err(anyhow::Error::msg)?;
    let db = splat_db::connect(&env.database_url).await?;
    let client = NxapiClient::new(env.credentials, &env.user_agent, Endpoints::default())?;
    let mut ticks = tokio::time::interval(CYCLE.unsigned_abs());
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    tracing::info!("Worker d'import démarré, un cycle toutes les {} min.", CYCLE.as_mins());

    // Un cycle interrompu ne laisse rien d'à moitié écrit : chaque match est importé dans une transaction.
    tokio::select! {
        _ = async {
            loop {
                ticks.tick().await;
                match run_import_cycle(&db, &client, &env.key, jiff::Timestamp::now()).await {
                    Ok(outcomes) => log(&outcomes),
                    Err(e) => tracing::error!("Cycle d'import impossible : {e}"),
                }
            }
        } => {}
        _ = shutdown_signal() => tracing::info!("Signal reçu, arrêt."),
    }
    db.close().await;
    Ok(())
}

fn log(outcomes: &[(uuid::Uuid, CycleOutcome)]) {
    tracing::info!("Cycle terminé : {} match(s) en fenêtre d'import.", outcomes.len());
    for (match_id, outcome) in outcomes {
        match outcome {
            CycleOutcome::Error(e) => tracing::warn!("Match {match_id} : {e}"),
            other => tracing::info!("Match {match_id} : {other:?}"),
        }
    }
}

async fn shutdown_signal() {
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("signal SIGTERM");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = term.recv() => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variables() {
        let key = "00".repeat(32);
        let full: HashMap<String, String> = [
            ("DATABASE_URL", "u"),
            ("NINTENDO_TOKEN_KEY", key.as_str()),
            ("NXAPI_CLIENT_ID", "id"),
            ("NXAPI_CLIENT_SECRET", "secret"),
            ("NXAPI_CLIENT_VERSION", "v"),
            ("SITE_URL", "https://example.test"),
        ]
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .into();
        assert_eq!(read_worker_env(&full).ok().unwrap().user_agent, "splat-league/dev (+https://example.test)");
        for name in full.keys() {
            let mut env = full.clone();
            env.insert(name.clone(), String::new());
            assert!(read_worker_env(&env).err().unwrap().contains(name.as_str()));
        }
        let mut env = full.clone();
        env.insert("NINTENDO_TOKEN_KEY".into(), "court".into());
        assert!(read_worker_env(&env).err().unwrap().contains("NINTENDO_TOKEN_KEY"));
    }
}
