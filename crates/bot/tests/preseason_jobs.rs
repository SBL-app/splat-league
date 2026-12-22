//! Tâches planifiées de la pré-saison (#27), lancées par le registre de production.
#[path = "../../db/tests/common/mod.rs"]
mod common;

use common::{Seed, at};
use splat_bot::jobs::{JobCtx, registry, run_tick};
use splat_db::preseason::{create_preseason, generate_week_draft, publish_week};
use splat_db::seeding::save_first_seeding;
use uuid::Uuid;

// Semaines de Paris (lundi 00:00) : semaine 1 du 2027-01-03T23:00Z au 2027-01-10T22:59:59.999Z, semaine 2 ensuite.
const SEMAINE_1: &str = "2027-01-03T23:00:00Z";
const AVANT_RONDE_2: &str = "2027-01-10T22:59:00Z";
const RONDE_2: &str = "2027-01-10T23:00:00Z";

/// Saison en inscription, pré-saison de 3 semaines configurée (conteneur pas créé), 4 équipes.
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
    (s, season)
}

async fn seed(s: &Seed, season: Uuid) {
    let teams: Vec<Uuid> =
        sqlx::query_scalar("select id from season_teams order by created_at, id").fetch_all(&s.db).await.unwrap();
    save_first_seeding(&s.db, season, &teams, &[2, 2]).await.unwrap();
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
async fn brouillon_du_lundi_genere_une_fois_et_staff_prevenu(db: sqlx::PgPool) {
    let (s, season) = setup(db).await;
    seed(&s, season).await;
    tick(&s, "2027-01-03T22:59:00Z").await;
    assert_eq!(s.count("select count(*) from weeks").await, 0, "semaine 1 pas commencée");

    // Lundi 00:00 : conteneur créé, brouillon invisible, un seul message au staff. Un redémarrage ne refait rien.
    tick(&s, SEMAINE_1).await;
    let w1 = round_matches(&s, 1).await;
    assert_eq!(w1.len(), 2);
    tick(&s, "2027-01-04T10:00:00Z").await;
    assert_eq!(round_matches(&s, 1).await, w1, "jamais refait");
    assert_eq!(s.count("select count(*) from weeks where published_at is not null").await, 0, "publié par l'admin seulement");
    let events = s.events().await;
    assert_eq!(events.len(), 1);
    assert_eq!(
        (events[0].0.as_str(), &events[0].1["week"], &events[0].1["matches"]),
        ("preseason.draft_ready", &1.into(), &2.into())
    );

    // Semaine 1 jamais publiée : la 2 vient quand même, et le brouillon passé ne devient pas « non joué ».
    tick(&s, RONDE_2).await;
    assert_eq!(round_matches(&s, 2).await.len(), 2);
    assert_eq!(round_matches(&s, 1).await, w1);
    assert_eq!(s.events().await.len(), 2);

    // Semaine 3 manquée en entier : pas de rattrapage.
    tick(&s, "2027-01-25T10:00:00Z").await;
    assert!(round_matches(&s, 3).await.is_empty());
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn sans_seeding_le_brouillon_reste_vide_et_le_staff_le_sait(db: sqlx::PgPool) {
    let (s, season) = setup(db).await;
    tick(&s, SEMAINE_1).await;
    tick(&s, "2027-01-04T10:00:00Z").await;
    let events = s.events().await;
    assert_eq!(events.len(), 1, "une seule alerte");
    assert_eq!(events[0].1["warnings"], serde_json::json!(["le premier seeding n'est pas enregistré"]));
    seed(&s, season).await;
    generate_week_draft(&s.db, season, 1, at("2027-01-04T11:00:00Z")).await.unwrap();
    assert_eq!(round_matches(&s, 1).await.len(), 2);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn match_non_joue_a_l_echeance_passe_non_joue_sans_sanction(db: sqlx::PgPool) {
    let (s, season) = setup(db).await;
    seed(&s, season).await;
    create_preseason(&s.db, season).await.unwrap();
    generate_week_draft(&s.db, season, 1, at(SEMAINE_1)).await.unwrap();
    publish_week(&s.db, season, 1, at(SEMAINE_1)).await.unwrap();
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
    assert_eq!(s.count("select count(*) from bot_events where kind <> 'preseason.draft_ready'").await, 0);
}
