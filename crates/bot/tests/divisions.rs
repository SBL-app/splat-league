use std::sync::Mutex;

use serde_json::json;
use splat_bot::divisions::{GuildChannels, category_name, handle_created, handle_renamed};
use splat_db::admin::{create_division, update_division};
use splat_db::bot_events::{BotEventRow, claim_bot_events};
use sqlx::PgPool;
use uuid::Uuid;

/// Discord factice : liste des salons vivants (id, nom, parent) et compteur d'identifiants.
#[derive(Default)]
struct Fake {
    channels: Mutex<Vec<(String, String)>>,
    next: Mutex<u32>,
}

impl Fake {
    fn add(&self, name: &str) -> String {
        let mut n = self.next.lock().unwrap();
        *n += 1;
        let id = format!("{}", 1000 + *n);
        self.channels.lock().unwrap().push((id.clone(), name.into()));
        id
    }
    fn names(&self) -> Vec<String> {
        self.channels.lock().unwrap().iter().map(|c| c.1.clone()).collect()
    }
}

impl GuildChannels for Fake {
    async fn create_category(&self, _: &str, name: &str) -> anyhow::Result<String> {
        Ok(self.add(name))
    }
    async fn create_text(&self, _: &str, _: &str, name: &str) -> anyhow::Result<String> {
        Ok(self.add(name))
    }
    async fn exists(&self, id: &str) -> anyhow::Result<bool> {
        Ok(self.channels.lock().unwrap().iter().any(|c| c.0 == id))
    }
    async fn rename(&self, id: &str, name: &str) -> anyhow::Result<()> {
        self.channels.lock().unwrap().iter_mut().filter(|c| c.0 == id).for_each(|c| c.1 = name.into());
        Ok(())
    }
}

async fn setup(db: &PgPool) -> (Uuid, BotEventRow) {
    let org: Uuid = sqlx::query_scalar("insert into organizations (discord_guild_id, name) values ('1', 'Org') returning id")
        .fetch_one(db)
        .await
        .unwrap();
    let season: Uuid = sqlx::query_scalar(
        "with lg as (insert into leagues (organization_id, name) values ($1, 'L') returning id)
         insert into seasons (organization_id, league_id, name, status, first_monday, catchup_weeks)
         values ($1, (select id from lg), 'S1', 'registration', '2027-01-04', 1) returning id",
    )
    .bind(org)
    .fetch_one(db)
    .await
    .unwrap();
    let d = create_division(db, season, "D1", 1).await.unwrap();
    let ev = claim_bot_events(db, 10, jiff::Timestamp::now()).await.unwrap().remove(0);
    assert_eq!(ev.payload, json!({ "division_id": d.id }));
    (d.id, ev)
}

async fn ids(db: &PgPool, d: Uuid) -> Vec<Option<String>> {
    let r: (Option<String>, Option<String>, Option<String>, Option<String>) = sqlx::query_as(
        "select discord_category_id, results_channel_id, weekly_channel_id, chat_channel_id from divisions where id = $1",
    )
    .bind(d)
    .fetch_one(db)
    .await
    .unwrap();
    vec![r.0, r.1, r.2, r.3]
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn creation_complete_puis_rejeu_sans_doublon(db: PgPool) {
    let (d, ev) = setup(&db).await;
    let fake = Fake::default();
    handle_created(&db, &fake, &ev).await.unwrap();
    assert_eq!(fake.names(), ["S1 — D1", "résultats", "matchs-de-la-semaine", "discussion"]);
    assert!(ids(&db, d).await.iter().all(Option::is_some));
    handle_created(&db, &fake, &ev).await.unwrap();
    assert_eq!(fake.names().len(), 4);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn salon_supprime_a_la_main_est_recree(db: PgPool) {
    let (d, ev) = setup(&db).await;
    let fake = Fake::default();
    handle_created(&db, &fake, &ev).await.unwrap();
    let before = ids(&db, d).await;
    fake.channels.lock().unwrap().retain(|c| Some(&c.0) != before[2].as_ref());
    handle_created(&db, &fake, &ev).await.unwrap();
    let after = ids(&db, d).await;
    assert_eq!(fake.names().len(), 4);
    assert_ne!(before[2], after[2]);
    assert_eq!((&before[0], &before[1], &before[3]), (&after[0], &after[1], &after[3]));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn renommage_de_la_categorie(db: PgPool) {
    let (d, ev) = setup(&db).await;
    let fake = Fake::default();
    handle_renamed(&db, &fake, &ev).await.unwrap(); // pas encore de catégorie : rien
    assert!(fake.names().is_empty());
    handle_created(&db, &fake, &ev).await.unwrap();
    update_division(&db, d, Some("Élite"), None).await.unwrap();
    handle_renamed(&db, &fake, &ev).await.unwrap();
    assert_eq!(fake.names()[0], "S1 — Élite");
}

#[test]
fn nom_de_categorie_tronque_a_100_caracteres() {
    assert_eq!(category_name("S1", "D1"), "S1 — D1");
    assert_eq!(category_name(&"é".repeat(150), "D").chars().count(), 100);
}

/// Tournoi (#266) : pas de « matchs de la semaine ».
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn salons_d_un_tournoi(db: PgPool) {
    let (_, ev) = setup(&db).await;
    sqlx::query("update seasons set kind = 'tournament', starts_at = now()").execute(&db).await.unwrap();
    let fake = Fake::default();
    handle_created(&db, &fake, &ev).await.unwrap();
    assert_eq!(fake.names(), ["S1 — D1", "résultats", "matchs-du-tournoi", "discussion"]);
}
