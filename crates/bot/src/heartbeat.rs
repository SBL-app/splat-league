//! Heartbeat Uptime Kuma (#40) : un `GET` sur `UPTIME_KUMA_PUSH_URL` à chaque période, seulement si la
//! passerelle Discord est prête. Un échec est journalisé, jamais fatal : la sonde push passe « down » d'elle-même.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::sync::watch;
use tokio::time::MissedTickBehavior;

pub async fn run(url: String, period: Duration, ready: Arc<AtomicBool>, mut stop: watch::Receiver<bool>) {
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
        if !ready.load(Ordering::Relaxed) {
            continue;
        }
        // Sans l'URL dans le message : elle contient le jeton de la sonde.
        match client.get(&url).send().await.and_then(reqwest::Response::error_for_status) {
            Ok(_) => tracing::debug!("heartbeat envoyé"),
            Err(e) => tracing::warn!("heartbeat Uptime Kuma en échec : {}", e.without_url()),
        }
    }
}
