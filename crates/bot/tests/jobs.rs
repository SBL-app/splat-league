use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use jiff::Timestamp;
use splat_bot::jobs::{Job, JobCtx, registry, run_tick};
use sqlx::PgPool;
use uuid::Uuid;

fn at(s: &str) -> Timestamp {
    s.parse().unwrap()
}

fn ctx(db: &PgPool, now: &str) -> JobCtx {
    JobCtx { db: db.clone(), http: None, now: at(now) }
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn une_tache_en_erreur_ou_en_panique_n_arrete_pas_les_autres(db: PgPool) {
    let ran = Arc::new(AtomicUsize::new(0));
    let r = ran.clone();
    let jobs = vec![
        Job::new("erreur", |_| async { Err(anyhow::anyhow!("boum")) }),
        Job::new("panique", |_| async { panic!("boum") }),
        Job::new("ok", move |_| {
            let r = r.clone();
            async move {
                r.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
        }),
    ];
    let c = ctx(&db, "2027-01-07T00:00:00Z");
    assert_eq!(run_tick(&jobs, &c).await, ["erreur", "panique"]);
    // Retentées au tour suivant.
    assert_eq!(run_tick(&jobs, &c).await, ["erreur", "panique"]);
    assert_eq!(ran.load(Ordering::SeqCst), 2);
}

/// Match en attente de validation, échéance 24 h après la saisie (clés étrangères ignorées : seul le statut compte ici).
async fn awaiting_match(db: &PgPool, deadline: &str) -> Uuid {
    let mut conn = db.acquire().await.unwrap();
    sqlx::query("set session_replication_role = replica").execute(&mut *conn).await.unwrap();
    let id = sqlx::query_scalar(
        "insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id, status, validation_deadline)
         values (gen_random_uuid(), gen_random_uuid(), gen_random_uuid(), gen_random_uuid(), gen_random_uuid(), gen_random_uuid(), 'awaiting_validation', $1)
         returning id",
    )
    .bind(splat_db::ts(at(deadline)))
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    sqlx::query("set session_replication_role = origin").execute(&mut *conn).await.unwrap();
    id
}

async fn status(db: &PgPool, id: Uuid) -> String {
    sqlx::query_scalar("select status::text from matches where id = $1").bind(id).fetch_one(db).await.unwrap()
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn validation_automatique_a_24_h_et_idempotente(db: PgPool) {
    // Score soumis le 6 à 21 h : échéance le 7 à 21 h.
    let id = awaiting_match(&db, "2027-01-07T21:00:00Z").await;
    let jobs = registry();
    assert!(run_tick(&jobs, &ctx(&db, "2027-01-07T20:59:00Z")).await.is_empty());
    assert_eq!(status(&db, id).await, "awaiting_validation");
    assert!(run_tick(&jobs, &ctx(&db, "2027-01-07T21:00:00Z")).await.is_empty());
    assert_eq!(status(&db, id).await, "validated");
    assert!(run_tick(&jobs, &ctx(&db, "2027-01-07T21:01:00Z")).await.is_empty());
    assert_eq!(status(&db, id).await, "validated");
}

/// Contrat dont dépend `main` : la boucle s'arrête dès que le signal d'arrêt est émis
/// (émis aussi quand `client.start()` revient sans signal OS).
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn run_s_arrete_sur_signal_d_arret(db: PgPool) {
    let (tx, rx) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(splat_bot::jobs::run(db, None, vec![], rx));
    tx.send(true).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), task).await.expect("la boucle doit s'arrêter").unwrap();
}

/// Match avec sa semaine (clés étrangères ignorées : seuls statut, type et fin de semaine comptent ici).
async fn match_in_week(db: &PgPool, status: &str, kind: &str, week_ends_at: &str) -> Uuid {
    let mut conn = db.acquire().await.unwrap();
    sqlx::query("set session_replication_role = replica").execute(&mut *conn).await.unwrap();
    let (org, division, week) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    sqlx::query("insert into weeks (id, organization_id, division_id, index, starts_at, ends_at) values ($1, $2, $3, 1, $4, $4)")
        .bind(week)
        .bind(org)
        .bind(division)
        .bind(splat_db::ts(at(week_ends_at)))
        .execute(&mut *conn)
        .await
        .unwrap();
    let id = sqlx::query_scalar(
        "insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id, status, kind, playoff_round, playoff_position)
         values ($1, $2, $3, $3, gen_random_uuid(), gen_random_uuid(), $4::match_status, $5::match_kind, null, null) returning id",
    )
    .bind(org)
    .bind(division)
    .bind(week)
    .bind(status)
    .bind(kind)
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    sqlx::query("set session_replication_role = origin").execute(&mut *conn).await.unwrap();
    id
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn echeance_de_semaine_staff_apres_la_fin_et_idempotente(db: PgPool) {
    let planifie = match_in_week(&db, "scheduled", "regular", "2027-01-10T21:59:59Z").await;
    let en_cours = match_in_week(&db, "in_progress", "regular", "2027-01-17T21:59:59Z").await;
    let valide = match_in_week(&db, "validated", "regular", "2027-01-10T21:59:59Z").await;
    let jobs = registry();
    // Borne incluse : à la seconde exacte de fin de semaine, rien ne bouge.
    assert!(run_tick(&jobs, &ctx(&db, "2027-01-10T21:59:59Z")).await.is_empty());
    assert_eq!(status(&db, planifie).await, "scheduled");
    for _ in 0..2 {
        assert!(run_tick(&jobs, &ctx(&db, "2027-01-11T00:00:00Z")).await.is_empty());
        assert_eq!(status(&db, planifie).await, "staff_decision");
        assert_eq!(status(&db, en_cours).await, "in_progress", "semaine pas échue");
        assert_eq!(status(&db, valide).await, "validated");
    }
}
