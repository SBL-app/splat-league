//! Consommation de la file `bot_events` (SPEC §15) : un gestionnaire par `kind`, traitement séquentiel.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use splat_db::Db;
use splat_db::bot_events::{BotEventRow, abandon_bot_event, claim_bot_events, mark_bot_event_done, mark_bot_event_failed};
use tokio::sync::watch;

pub const NO_HANDLER: &str = "aucun gestionnaire";
const BATCH: i64 = 20;
const POLL: Duration = Duration::from_secs(5);

/// Gestionnaire idempotent (voir README) : un événement peut être rejoué après un crash.
pub type Handler = Box<dyn Fn(BotEventRow) -> Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send>> + Send + Sync>;
pub type Registry = HashMap<&'static str, Handler>;

/// Traite un lot dans l'ordre de création ; s'arrête après l'événement en cours si `stop` est levé.
/// Renvoie le nombre d'événements examinés.
pub async fn process_batch(db: &Db, handlers: &Registry, stop: &watch::Receiver<bool>) -> splat_db::Result<usize> {
    let events = claim_bot_events(db, BATCH, jiff::Timestamp::now()).await?;
    let mut seen = 0;
    for ev in events {
        if *stop.borrow() {
            break;
        }
        seen += 1;
        let (id, now) = (ev.id, jiff::Timestamp::now());
        let Some(handler) = handlers.get(ev.kind.as_str()) else {
            tracing::error!("événement {id} : kind « {} » sans gestionnaire", ev.kind);
            abandon_bot_event(db, id, NO_HANDLER, now).await?;
            continue;
        };
        match handler(ev).await {
            Ok(()) => mark_bot_event_done(db, id, now).await?,
            Err(e) => {
                tracing::warn!("événement {id} en échec : {e:#}");
                mark_bot_event_failed(db, id, &format!("{e:#}"), now).await?;
            }
        }
    }
    Ok(seen)
}

/// Boucle toutes les 5 s jusqu'à `stop`.
pub async fn run(db: Db, handlers: Registry, mut stop: watch::Receiver<bool>) {
    while !*stop.borrow() {
        if let Err(e) = process_batch(&db, &handlers, &stop).await {
            tracing::error!("lecture de la file d'événements : {e}");
        }
        tokio::select! {
            _ = tokio::time::sleep(POLL) => {}
            _ = stop.changed() => {}
        }
    }
}
