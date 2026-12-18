mod common;

use common::Seed;
use serde_json::json;
use splat_db::bot_events::*;
use sqlx::PgPool;

fn now() -> jiff::Timestamp {
    jiff::Timestamp::now()
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn evenement_absent_si_transaction_annulee(db: PgPool) {
    let s = Seed::new(db.clone()).await;
    let mut tx = db.begin().await.unwrap();
    enqueue_bot_event(&mut tx, s.org, "test", &json!({})).await.unwrap();
    tx.rollback().await.unwrap();
    assert!(claim_bot_events(&db, 10, now()).await.unwrap().is_empty());
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn ordre_de_consommation_et_traites_exclus(db: PgPool) {
    let s = Seed::new(db.clone()).await;
    let mut tx = db.begin().await.unwrap();
    let a = enqueue_bot_event(&mut tx, s.org, "k", &json!({"n": 1})).await.unwrap();
    let b = enqueue_bot_event(&mut tx, s.org, "k", &json!({"n": 2})).await.unwrap();
    tx.commit().await.unwrap();
    let ids = |v: Vec<BotEventRow>| v.into_iter().map(|e| e.id).collect::<Vec<_>>();
    assert_eq!(ids(claim_bot_events(&db, 10, now()).await.unwrap()), [a, b]);
    mark_bot_event_done(&db, a, now()).await.unwrap();
    let left = claim_bot_events(&db, 10, now()).await.unwrap();
    assert_eq!(ids(left.clone()), [b]);
    assert_eq!(left[0].payload, json!({"n": 2}));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn cinq_echecs_abandonnent_l_evenement_avec_delai_croissant(db: PgPool) {
    let s = Seed::new(db.clone()).await;
    let id = enqueue_bot_event(&mut db.acquire().await.unwrap(), s.org, "k", &json!({})).await.unwrap();
    let t0 = now();
    for i in 0..MAX_ATTEMPTS {
        // Un échec reporte la reprise : rien avant 30 s × 2^i, relu juste après.
        let wait = 30 * (1i64 << i);
        let t = t0 + jiff::SignedDuration::from_hours(i as i64 * 10);
        assert_eq!(claim_bot_events(&db, 10, t).await.unwrap().len(), 1, "tentative {i}");
        mark_bot_event_failed(&db, id, "boum", t).await.unwrap();
        if i + 1 < MAX_ATTEMPTS {
            assert!(claim_bot_events(&db, 10, t + jiff::SignedDuration::from_secs(wait - 1)).await.unwrap().is_empty());
            assert_eq!(claim_bot_events(&db, 10, t + jiff::SignedDuration::from_secs(wait + 1)).await.unwrap().len(), 1);
        }
    }
    assert!(claim_bot_events(&db, 10, t0 + jiff::SignedDuration::from_hours(1000)).await.unwrap().is_empty());
    let (attempts, err, failed): (i32, Option<String>, bool) =
        sqlx::query_as("select attempts, last_error, failed_at is not null from bot_events where id = $1")
            .bind(id)
            .fetch_one(&db)
            .await
            .unwrap();
    assert_eq!((attempts, err.as_deref(), failed), (MAX_ATTEMPTS, Some("boum"), true));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn creation_et_renommage_de_division_enfilent_un_evenement(db: PgPool) {
    use splat_db::admin::{create_division, update_division};
    let s = Seed::new(db.clone()).await;
    let season = s.season("S1", "registration", "2027-01-04").await;
    let d = create_division(&db, season, "D1", 1).await.unwrap();
    // changer seulement le rang n'enfile rien ; un échec de validation non plus
    update_division(&db, d.id, None, Some(2)).await.unwrap();
    assert!(create_division(&db, season, "Zéro", 0).await.is_err());
    update_division(&db, d.id, Some("Élite"), None).await.unwrap();
    let evs = claim_bot_events(&db, 10, now()).await.unwrap();
    let kinds: Vec<_> = evs.iter().map(|e| e.kind.as_str()).collect();
    assert_eq!(kinds, ["division.created", "division.renamed"]);
    assert!(evs.iter().all(|e| e.payload == json!({ "division_id": d.id }) && e.organization_id == s.org));
}
