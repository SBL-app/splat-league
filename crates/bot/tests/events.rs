use std::sync::{Arc, Mutex};

use serde_json::json;
use splat_bot::events::{Handler, NO_HANDLER, Registry, hold_lock, process_batch};
use splat_db::bot_events::{claim_bot_events, enqueue_bot_event};
use sqlx::PgPool;
use tokio::sync::watch;

async fn org(db: &PgPool) -> uuid::Uuid {
    sqlx::query_scalar("insert into organizations (discord_guild_id, name) values ('g1', 'Org') returning id")
        .fetch_one(db)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn boucle_avec_gestionnaire_factice(db: PgPool) {
    let org = org(&db).await;
    let mut conn = db.acquire().await.unwrap();
    for n in 1..=2 {
        enqueue_bot_event(&mut conn, org, "ok", &json!({ "n": n })).await.unwrap();
    }
    enqueue_bot_event(&mut conn, org, "ko", &json!({})).await.unwrap();
    enqueue_bot_event(&mut conn, org, "inconnu", &json!({})).await.unwrap();

    let seen = Arc::new(Mutex::new(vec![]));
    let s = seen.clone();
    let ok: Handler = Box::new(move |ev| {
        s.lock().unwrap().push(ev.payload["n"].as_i64().unwrap());
        Box::pin(async { Ok(()) })
    });
    let ko: Handler = Box::new(|_| Box::pin(async { Err(anyhow::anyhow!("discord HS")) }));
    let handlers: Registry = [("ok", ok), ("ko", ko)].into();
    let (_tx, stop) = watch::channel(false);

    assert_eq!(process_batch(&db, &handlers, &stop).await.unwrap(), 4);
    assert_eq!(*seen.lock().unwrap(), [1, 2]);
    // « ko » reste à rejouer plus tard (1 tentative) ; « ok » traités, « inconnu » abandonné immédiatement.
    let later = jiff::Timestamp::now() + jiff::SignedDuration::from_hours(1);
    let left = claim_bot_events(&db, 10, later).await.unwrap();
    assert_eq!(left.iter().map(|e| (e.kind.as_str(), e.attempts)).collect::<Vec<_>>(), [("ko", 1)]);
    let err: String = sqlx::query_scalar("select last_error from bot_events where kind = 'inconnu' and failed_at is not null")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(err, NO_HANDLER);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn arret_demande_ne_traite_rien(db: PgPool) {
    let org = org(&db).await;
    enqueue_bot_event(&mut db.acquire().await.unwrap(), org, "ok", &json!({})).await.unwrap();
    let (_tx, stop) = watch::channel(true);
    assert_eq!(process_batch(&db, &Registry::new(), &stop).await.unwrap(), 0);
    assert_eq!(claim_bot_events(&db, 10, jiff::Timestamp::now()).await.unwrap().len(), 1);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn panique_du_gestionnaire_comptee_comme_echec(db: PgPool) {
    let org = org(&db).await;
    let mut conn = db.acquire().await.unwrap();
    enqueue_bot_event(&mut conn, org, "boom", &json!({})).await.unwrap();
    enqueue_bot_event(&mut conn, org, "ok", &json!({})).await.unwrap();
    let boom: Handler = Box::new(|_| Box::pin(async { panic!("boum") }));
    let ok: Handler = Box::new(|_| Box::pin(async { Ok(()) }));
    let handlers: Registry = [("boom", boom), ("ok", ok)].into();
    let (_tx, stop) = watch::channel(false);
    assert_eq!(process_batch(&db, &handlers, &stop).await.unwrap(), 2);
    let (attempts, err): (i32, String) =
        sqlx::query_as("select attempts, last_error from bot_events where kind = 'boom'").fetch_one(&db).await.unwrap();
    assert_eq!(attempts, 1);
    assert!(err.contains("gestionnaire interrompu"));
    // Le suivant a bien été traité, et l'échec attend son délai de reprise.
    assert!(claim_bot_events(&db, 10, jiff::Timestamp::now()).await.unwrap().is_empty());
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn une_seule_instance_consomme(db: PgPool) {
    let (mut a, mut b) = (None, None);
    assert!(hold_lock(&db, &mut a).await.unwrap());
    assert!(hold_lock(&db, &mut a).await.unwrap(), "réentrant pour le détenteur");
    assert!(!hold_lock(&db, &mut b).await.unwrap());
    assert!(b.is_none());
}
