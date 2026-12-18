//! Tâches planifiées de la pré-saison (#27), lancées par le registre de production.
#[path = "../../db/tests/common/mod.rs"]
mod common;

use common::{Seed, at};
use splat_bot::jobs::{JobCtx, registry, run_tick};
use splat_db::preseason::{GenerateOpts, create_preseason, generate_preseason_round};
use uuid::Uuid;

// Semaines de Paris (lundi 00:00) : ronde 1 du 2027-01-03T23:00Z au 2027-01-10T22:59:59.999Z, ronde 2 ensuite.
const AVANT_RONDE_2: &str = "2027-01-10T22:59:00Z";
const RONDE_2: &str = "2027-01-10T23:00:00Z";

/// Saison en inscription, pré-saison de 3 rondes créée, 4 équipes.
async fn setup(db: sqlx::PgPool) -> (Seed, Uuid) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "registration", "2027-02-01").await;
    sqlx::query("update seasons set preseason_rounds = 3, preseason_first_monday = '2027-01-04' where id = $1")
        .bind(season)
        .execute(&s.db)
        .await
        .unwrap();
    for i in 0..4 {
        s.team_with_players(season, &format!("T{i}"), None, 4).await;
    }
    create_preseason(&s.db, season).await.unwrap();
    (s, season)
}

async fn tick(s: &Seed, now: &str) {
    let failed = run_tick(&registry(), &JobCtx { db: s.db.clone(), http: None, now: at(now) }).await;
    assert!(failed.is_empty(), "tâches en échec : {failed:?}");
}

async fn round_matches(s: &Seed, round: i32) -> Vec<(Uuid, String)> {
    sqlx::query_as(
        "select m.id, m.status::text from matches m join weeks w on w.id = m.week_id where w.kind = 'preseason' and w.index = $1
         order by m.id",
    )
    .bind(round)
    .fetch_all(&s.db)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn ronde_suivante_generee_une_fois_au_lundi_meme_si_la_precedente_n_est_pas_jouee(db: sqlx::PgPool) {
    let (s, season) = setup(db).await;
    // Ronde 1 jamais générée par la tâche, même longtemps après.
    tick(&s, "2027-02-01T00:00:00Z").await;
    assert!(round_matches(&s, 1).await.is_empty());
    assert!(round_matches(&s, 2).await.is_empty(), "ronde 1 absente : la 2 attend");

    generate_preseason_round(&s.db, season, 1, GenerateOpts::default()).await.unwrap();
    tick(&s, AVANT_RONDE_2).await;
    assert!(round_matches(&s, 2).await.is_empty(), "semaine pas commencée");

    // Aucun match de la ronde 1 joué : la ronde 2 est générée quand même.
    tick(&s, RONDE_2).await;
    let r2 = round_matches(&s, 2).await;
    assert_eq!(r2.len(), 2);
    tick(&s, "2027-01-11T00:00:00Z").await;
    assert_eq!(round_matches(&s, 2).await, r2, "jamais régénérée");
    assert!(round_matches(&s, 3).await.is_empty());
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn match_non_joue_a_l_echeance_passe_non_joue_sans_sanction(db: sqlx::PgPool) {
    let (s, season) = setup(db).await;
    generate_preseason_round(&s.db, season, 1, GenerateOpts::default()).await.unwrap();
    let r1 = round_matches(&s, 1).await;
    // Le second est planifié, le premier non.
    sqlx::query("update matches set status = 'scheduled', scheduled_at = '2027-01-08T19:00:00Z' where id = $1")
        .bind(r1[1].0)
        .execute(&s.db)
        .await
        .unwrap();
    let r1 = round_matches(&s, 1).await;
    tick(&s, AVANT_RONDE_2).await;
    assert_eq!(round_matches(&s, 1).await, r1, "semaine pas échue");

    // `ends_at` + 1 min, saison toujours en inscription ; deuxième passage sans effet.
    for _ in 0..2 {
        tick(&s, "2027-01-10T23:00:59.999Z").await;
        assert!(round_matches(&s, 1).await.iter().all(|(_, st)| st == "not_played"));
    }
    assert_eq!(s.count("select count(*) from matches where forfeit_loser is not null").await, 0);
    assert_eq!(s.count("select count(*) from postponements").await, 0);
    assert_eq!(s.count("select count(*) from bot_events").await, 0);
}
