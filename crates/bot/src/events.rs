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
        // Dans sa propre tâche : une panique devient un échec de l'événement, pas la mort de la boucle.
        let outcome = match tokio::spawn(handler(ev)).await {
            Ok(r) => r,
            Err(e) => Err(anyhow::anyhow!("gestionnaire interrompu : {e}")),
        };
        match outcome {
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
/// Une seule instance consomme à la fois : verrou consultatif de session, tenu sur une connexion dédiée et reconfirmé
/// à chaque tour (réentrant). Une autre instance (recouvrement de déploiement) attend et n'envoie rien en double ;
/// si la connexion meurt, le verrou saute avec elle et le tour suivant le reprend ou cède la place.
pub async fn run(db: Db, handlers: Registry, mut stop: watch::Receiver<bool>) {
    let mut lock: Option<sqlx::pool::PoolConnection<sqlx::Postgres>> = None;
    while !*stop.borrow() {
        match hold_lock(&db, &mut lock).await {
            Ok(true) => {
                if let Err(e) = process_batch(&db, &handlers, &stop).await {
                    tracing::error!("lecture de la file d'événements : {e}");
                }
            }
            Ok(false) => tracing::info!("file d'événements consommée par une autre instance, attente"),
            Err(e) => {
                tracing::error!("verrou de la file d'événements : {e}");
                lock = None;
            }
        }
        tokio::select! {
            _ = tokio::time::sleep(POLL) => {}
            _ = stop.changed() => {}
        }
    }
    if let Some(mut conn) = lock {
        let _ = sqlx::query("select pg_advisory_unlock($1)").bind(LOCK_KEY).execute(&mut *conn).await;
    }
}

const LOCK_KEY: i64 = 0x5350_4c41_5442_4531; // « SPLATBE1 »

/// `true` si cette instance détient le verrou de consommation.
pub async fn hold_lock(db: &Db, conn: &mut Option<sqlx::pool::PoolConnection<sqlx::Postgres>>) -> sqlx::Result<bool> {
    if conn.is_none() {
        *conn = Some(db.acquire().await?);
    }
    let c = conn.as_mut().expect("connexion dédiée");
    let got: bool = sqlx::query_scalar("select pg_try_advisory_lock($1)").bind(LOCK_KEY).fetch_one(&mut **c).await?;
    if !got {
        *conn = None;
    }
    Ok(got)
}
