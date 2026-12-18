use std::sync::{Arc, Mutex};

use jiff::Timestamp;
use splat_bot::jobs::weekly_standings::post_due;
use splat_bot::messages::{Message, Messenger};
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Clone, Default)]
struct Fake(Arc<Mutex<Vec<(String, Message)>>>);

impl Messenger for Fake {
    async fn post_to_channel(&self, channel_id: &str, msg: &Message) -> anyhow::Result<()> {
        self.0.lock().unwrap().push((channel_id.into(), msg.clone()));
        Ok(())
    }
    async fn send_dm(&self, _: &str, _: &Message) -> anyhow::Result<()> {
        Ok(())
    }
}

fn at(s: &str) -> Timestamp {
    s.parse().unwrap()
}

struct W {
    db: PgPool,
    division: Uuid,
}

/// Saison `status`, division avec `#résultats` (ou non), deux équipes dont un match validé 4–1, semaines 1..=3
/// commençant les 4, 11 et 18 janvier 2027 ; `kinds` donne le type de chaque semaine.
async fn world(db: PgPool, status: &str, channel: Option<&str>, kinds: [&str; 3]) -> W {
    let org: Uuid = sqlx::query_scalar("insert into organizations (discord_guild_id, name) values ('1', 'Org') returning id")
        .fetch_one(&db)
        .await
        .unwrap();
    let league: Uuid = sqlx::query_scalar("insert into leagues (organization_id, name) values ($1, 'L') returning id")
        .bind(org)
        .fetch_one(&db)
        .await
        .unwrap();
    let season: Uuid = sqlx::query_scalar("insert into seasons (organization_id, league_id, name, status, first_monday) values ($1, $2, 'S1', $3::season_status, '2027-01-04') returning id")
        .bind(org).bind(league).bind(status).fetch_one(&db).await.unwrap();
    let division: Uuid = sqlx::query_scalar("insert into divisions (organization_id, season_id, rank, name, results_channel_id) values ($1, $2, 1, 'D1', $3) returning id")
        .bind(org).bind(season).bind(channel).fetch_one(&db).await.unwrap();
    let mut weeks = vec![];
    for (i, kind) in kinds.iter().enumerate() {
        let start = format!("2027-01-{:02}T00:00:00Z", 4 + 7 * i);
        let end = format!("2027-01-{:02}T23:59:59Z", 10 + 7 * i);
        let w: Uuid = sqlx::query_scalar("insert into weeks (organization_id, division_id, index, starts_at, ends_at, kind) values ($1, $2, $3, $4::timestamptz, $5::timestamptz, $6::week_kind) returning id")
            .bind(org).bind(division).bind(i as i32 + 1).bind(start).bind(end).bind(*kind).fetch_one(&db).await.unwrap();
        weeks.push(w);
    }
    let mut st = vec![];
    for name in ["Les Pieuvres", "Les Calamars"] {
        let t: Uuid = sqlx::query_scalar("insert into teams (organization_id, name) values ($1, $2) returning id")
            .bind(org)
            .bind(name)
            .fetch_one(&db)
            .await
            .unwrap();
        st.push(sqlx::query_scalar::<_, Uuid>("insert into season_teams (organization_id, season_id, team_id, division_id) values ($1, $2, $3, $4) returning id")
            .bind(org).bind(season).bind(t).bind(division).fetch_one(&db).await.unwrap());
    }
    let m: Uuid = sqlx::query_scalar("insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id, status) values ($1, $2, $3, $3, $4, $5, 'validated') returning id")
        .bind(org).bind(division).bind(weeks[0]).bind(st[0]).bind(st[1]).fetch_one(&db).await.unwrap();
    for (n, w) in "AAABA".chars().enumerate() {
        sqlx::query("insert into games (organization_id, match_id, number, mode, stage, winner) values ($1, $2, $3, 'SZ', 'scorch-gorge', $4)")
            .bind(org).bind(m).bind(n as i32 + 1).bind(w.to_string()).execute(&db).await.unwrap();
    }
    W { db, division }
}

const REG: [&str; 3] = ["regular", "regular", "regular"];

async fn run(w: &W, now: &str) -> (usize, Vec<(String, Message)>) {
    let fake = Fake::default();
    let n = post_due(&w.db, &fake, "https://ligue.test", at(now)).await.unwrap();
    let sent = fake.0.lock().unwrap().clone();
    (n, sent)
}

async fn posted(w: &W) -> Vec<bool> {
    sqlx::query_scalar("select standings_posted_at is not null from weeks order by index").fetch_all(&w.db).await.unwrap()
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn semaine_1_aucun_message_semaine_2_un_message_une_seule_fois(db: PgPool) {
    let w = world(db, "running", Some("700"), REG).await;
    assert_eq!(run(&w, "2027-01-05T09:00:00Z").await.0, 0, "lundi de la semaine 1");
    let (n, sent) = run(&w, "2027-01-11T00:00:00Z").await;
    assert_eq!((n, sent.len()), (1, 1));
    assert_eq!(sent[0].0, "700");
    let c = &sent[0].1.content;
    assert!(c.starts_with("**Classement après la semaine 1**\n```"), "{c}");
    assert!(c.contains("Les Pieuvres") && c.contains("Les Calamars"));
    assert!(c.ends_with(&format!("https://ligue.test/divisions/{}", w.division)), "{c}");
    assert!(sent[0].1.users.is_empty() && sent[0].1.roles.is_empty());
    assert_eq!(run(&w, "2027-01-11T00:01:00Z").await.0, 0, "deuxième passage");
    let p = posted(&w).await;
    assert_eq!(p, [false, true, false]);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn rien_si_semaine_pas_commencee_ou_saison_non_running(db: PgPool) {
    let w = world(db, "running", Some("700"), REG).await;
    assert_eq!(run(&w, "2027-01-10T23:59:59Z").await.0, 0);
    sqlx::query("update seasons set status = 'finished'").execute(&w.db).await.unwrap();
    assert_eq!(run(&w, "2027-02-01T00:00:00Z").await.0, 0);
    assert!(posted(&w).await.iter().all(|p| !p));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn sans_salon_rien_n_est_envoye_puis_le_salon_arrive(db: PgPool) {
    let w = world(db, "running", None, REG).await;
    assert_eq!(run(&w, "2027-01-12T00:00:00Z").await.0, 0);
    assert!(posted(&w).await.iter().all(|p| !p));
    sqlx::query("update divisions set results_channel_id = '700'").execute(&w.db).await.unwrap();
    assert_eq!(run(&w, "2027-01-12T00:01:00Z").await.0, 1);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn semaines_manquees_seule_la_plus_recente_est_postee(db: PgPool) {
    let w = world(db, "running", Some("700"), REG).await;
    let (n, sent) = run(&w, "2027-01-20T00:00:00Z").await;
    assert_eq!((n, sent.len()), (1, 1));
    assert!(sent[0].1.content.contains("Classement après la semaine 2"), "{}", sent[0].1.content);
    let p = posted(&w).await;
    assert_eq!(p, [false, true, true]);
    assert_eq!(run(&w, "2027-01-21T00:00:00Z").await.0, 0);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn semaine_de_rattrapage_titre_avant_le_rattrapage(db: PgPool) {
    let w = world(db, "running", Some("700"), ["regular", "regular", "catchup"]).await;
    run(&w, "2027-01-11T00:00:00Z").await;
    let (_, sent) = run(&w, "2027-01-18T00:00:00Z").await;
    assert!(sent[0].1.content.contains("**Classement avant le rattrapage**"), "{}", sent[0].1.content);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn semaine_de_barrage_ignoree(db: PgPool) {
    let w = world(db, "running", Some("700"), ["regular", "regular", "tiebreak"]).await;
    run(&w, "2027-01-11T00:00:00Z").await;
    let (n, sent) = run(&w, "2027-01-18T00:00:00Z").await;
    assert_eq!((n, sent.len()), (0, 0));
    assert_eq!(posted(&w).await, [false, true, false]);
}
