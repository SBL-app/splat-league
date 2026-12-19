//! Heartbeat Uptime Kuma (#40) : un `GET` sur `UPTIME_KUMA_PUSH_URL` à chaque période, seulement si la
//! passerelle Discord est prête. Un échec est journalisé, jamais fatal : la sonde push passe « down » d'elle-même.

use std::future::Future;
use std::time::Duration;

use poise::serenity_prelude as serenity;

use tokio::sync::watch;
use tokio::time::MissedTickBehavior;

/// Étape réelle des shards, lue à chaque tour : ne dépend pas de l'ordre d'arrivée des événements
/// (serenity traite chacun dans sa propre tâche).
pub async fn gateway_ready(shards: &serenity::ShardManager) -> bool {
    let runners = shards.runners.lock().await;
    !runners.is_empty() && runners.values().all(|r| r.stage == serenity::ConnectionStage::Connected)
}

/// `ready` est interrogée à chaque période ; rien n'est émis tant qu'elle répond `false`.
pub async fn run<F, Fut>(url: String, period: Duration, ready: F, mut stop: watch::Receiver<bool>)
where
    F: Fn() -> Fut,
    Fut: Future<Output = bool>,
{
    let client = match reqwest::Client::builder().timeout(Duration::from_secs(10)).build() {
        Ok(c) => c,
        Err(e) => return tracing::error!("heartbeat désactivé : client HTTP impossible : {e}"),
    };
    let mut tick = tokio::time::interval(period);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = tick.tick() => {}
            _ = stop.changed() => return,
        }
        if !ready().await {
            continue;
        }
        // Sans l'URL dans le message : elle contient le jeton de la sonde.
        match client.get(&url).send().await.and_then(reqwest::Response::error_for_status) {
            Ok(_) => tracing::debug!("heartbeat envoyé"),
            Err(e) => tracing::warn!("heartbeat Uptime Kuma en échec : {}", e.without_url()),
        }
    }
}
