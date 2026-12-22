//! Matchs libres (#226) : message aux capitaines défiés, fil et annonce du match accepté, sans doublon au rejeu.
#[path = "../../db/tests/common/mod.rs"]
mod common;

use std::sync::{Arc, Mutex};

use common::{Seed, at};
use splat_bot::announcements::Env;
use splat_bot::challenges::{handle_accepted, handle_created};
use splat_bot::divisions::GuildChannels;
use splat_bot::jobs::reminders::send_nudges;
use splat_bot::jobs::week_start::ThreadGateway;
use splat_bot::messages::{Message, Messenger, ThreadMessenger};
use splat_db::bot_events::{BotEventRow, claim_bot_events};
use splat_db::preseason::create_preseason;
use splat_db::preseason_challenges::{accept_challenge, cancel_challenge, create_challenge};
use uuid::Uuid;

#[derive(Default)]
struct Log {
    threads: Vec<(String, String)>,
    members: Vec<String>,
    posts: Vec<(String, String, usize)>,
    dms: Vec<(String, String)>,
    channels: Vec<String>,
    /// Le prochain `post_message` échoue (panne Discord).
    fail_next_post: bool,
}

#[derive(Clone, Default)]
struct Fake(Arc<Mutex<Log>>);

impl Messenger for Fake {
    async fn post_to_channel(&self, channel: &str, msg: &Message) -> anyhow::Result<()> {
        self.post_message(channel, msg).await.map(drop)
    }
    async fn send_dm(&self, user: &str, msg: &Message) -> anyhow::Result<()> {
        self.0.lock().unwrap().dms.push((user.into(), msg.content.clone()));
        Ok(())
    }
}

impl ThreadMessenger for Fake {
    async fn post_message(&self, channel: &str, msg: &Message) -> anyhow::Result<String> {
        let mut log = self.0.lock().unwrap();
        anyhow::ensure!(!std::mem::take(&mut log.fail_next_post), "panne");
        log.posts.push((channel.into(), msg.content.clone(), msg.buttons.len()));
        Ok((500 + log.posts.len()).to_string())
    }
    async fn edit_message(&self, _: &str, _: &str, _: &Message) -> anyhow::Result<()> {
        Ok(())
    }
    async fn pin_message(&self, _: &str, _: &str) -> anyhow::Result<()> {
        Ok(())
    }
    async fn unpin_message(&self, _: &str, _: &str) -> anyhow::Result<()> {
        Ok(())
    }
}

impl ThreadGateway for Fake {
    async fn create_private_thread(&self, channel: &str, name: &str) -> anyhow::Result<String> {
        let mut log = self.0.lock().unwrap();
        log.threads.push((channel.into(), name.into()));
        Ok((900 + log.threads.len()).to_string())
    }
    async fn add_member(&self, _: &str, user: &str) -> anyhow::Result<()> {
        self.0.lock().unwrap().members.push(user.into());
        Ok(())
    }
}

impl GuildChannels for Fake {
    async fn create_category(&self, _: &str, name: &str) -> anyhow::Result<String> {
        self.0.lock().unwrap().channels.push(name.into());
        Ok("700".into())
    }
    async fn create_text(&self, _: &str, _: &str, name: &str) -> anyhow::Result<String> {
        let mut log = self.0.lock().unwrap();
        log.channels.push(name.into());
        Ok((700 + log.channels.len()).to_string())
    }
    async fn exists(&self, _: &str) -> anyhow::Result<bool> {
        Ok(true)
    }
    async fn rename(&self, _: &str, _: &str) -> anyhow::Result<()> {
        Ok(())
    }
}

struct W {
    s: Seed,
    fake: Fake,
    env: Env<Fake>,
    teams: [Uuid; 2],
    caps: [Uuid; 2],
}

/// Pré-saison de 3 semaines (4 au 24 janvier 2027), saison en inscription, deux équipes de 4 (snowflakes 10x et 20x).
async fn world(db: sqlx::PgPool) -> W {
    let s = Seed::new(db).await;
    let season = s.season("S1", "registration", "2027-02-01").await;
    sqlx::query("update seasons set preseason_rounds = 3, preseason_first_monday = '2027-01-04' where id = $1")
        .bind(season)
        .execute(&s.db)
        .await
        .unwrap();
    create_preseason(&s.db, season).await.unwrap();
    let (mut teams, mut caps) = ([Uuid::nil(); 2], [Uuid::nil(); 2]);
    for (i, name) in ["Pieuvres", "Calamars"].into_iter().enumerate() {
        let (st, users) = s.team_with_players(season, name, None, 4).await;
        for (k, u) in users.iter().enumerate() {
            sqlx::query("update users set discord_id = $2 where id = $1")
                .bind(u)
                .bind(((i + 1) * 100 + k).to_string())
                .execute(&s.db)
                .await
                .unwrap();
        }
        (teams[i], caps[i]) = (st, users[0]);
    }
    let fake = Fake::default();
    let env = Env { db: s.db.clone(), discord: fake.clone(), site_url: "https://ligue.test".into() };
    W { s, fake, env, teams, caps }
}

const NOW: &str = "2027-01-06T12:00:00Z";

impl W {
    async fn challenge(&self) -> Uuid {
        create_challenge(&self.s.db, self.teams[0], self.teams[1], self.caps[0], at(NOW)).await.unwrap()
    }
    async fn event(&self, kind: &str) -> BotEventRow {
        let all = claim_bot_events(&self.s.db, 20, jiff::Timestamp::now()).await.unwrap();
        all.into_iter().find(|e| e.kind == kind).unwrap()
    }
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn capitaines_defies_prevenus_en_prive(db: sqlx::PgPool) {
    let w = world(db).await;
    let c = w.challenge().await;
    let ev = w.event("challenge.created").await;
    handle_created(&w.env, &ev).await.unwrap();
    {
        let log = w.fake.0.lock().unwrap();
        assert_eq!(log.dms.len(), 1, "le capitaine défié seulement");
        let (user, text) = &log.dms[0];
        assert_eq!(user, "200");
        assert!(text.contains("**Pieuvres** défie **Calamars**"), "{text}");
        assert!(text.contains(&format!("https://ligue.test/mon-equipe/inscription/{}#matchs-libres", w.teams[1])), "{text}");
        assert!(log.posts.is_empty());
    }
    // Annulé avant le passage du bot : rien.
    cancel_challenge(&w.s.db, c, w.caps[0], at(NOW)).await.unwrap();
    handle_created(&w.env, &ev).await.unwrap();
    assert_eq!(w.fake.0.lock().unwrap().dms.len(), 1);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn fil_et_annonce_une_seule_fois_meme_apres_une_panne(db: sqlx::PgPool) {
    let w = world(db).await;
    let c = w.challenge().await;
    let m = accept_challenge(&w.s.db, c, w.caps[1], at(NOW)).await.unwrap();
    let ev = w.event("challenge.accepted").await;
    // Panne après la création du fil : le rejeu reprend le même.
    w.fake.0.lock().unwrap().fail_next_post = true;
    assert!(handle_accepted(&w.env, &w.fake, &ev).await.is_err());
    for _ in 0..2 {
        handle_accepted(&w.env, &w.fake, &ev).await.unwrap();
    }
    {
        let log = w.fake.0.lock().unwrap();
        assert_eq!(log.channels, ["S1 — Pré-saison", "résultats", "matchs-de-la-semaine", "discussion"]);
        assert_eq!(log.threads, [("703".to_string(), "Pieuvres vs Calamars — match libre".to_string())]);
        for user in ["100", "103", "200", "203"] {
            assert!(log.members.iter().any(|m| m == user), "{user}");
        }
        assert_eq!(log.posts.len(), 2, "{:?}", log.posts);
        let (thread, first, buttons) = &log.posts[0];
        assert_eq!((thread.as_str(), *buttons), ("901", 1), "bouton « Proposer un créneau » seulement");
        assert!(
            first.contains("au plus tard le dimanche 24 janvier") && first.contains("Configuration de jeu à venir"),
            "{first}"
        );
        assert!(first.contains(&format!("https://ligue.test/matchs/{m}")));
        assert_eq!(log.posts[1].0, "703");
        assert!(log.posts[1].1.contains("**Pieuvres** – **Calamars** · <#901>"), "{}", log.posts[1].1);
    }
    // Relance : le jeudi de la dernière semaine, avec le texte de la pré-saison.
    assert_eq!(send_nudges(&w.s.db, &w.fake, at("2027-01-14T12:00:00Z")).await.unwrap(), 0);
    assert_eq!(send_nudges(&w.s.db, &w.fake, at("2027-01-20T12:00:00Z")).await.unwrap(), 0);
    assert_eq!(send_nudges(&w.s.db, &w.fake, at("2027-01-21T12:00:00Z")).await.unwrap(), 1);
    let log = w.fake.0.lock().unwrap();
    let nudge = log.posts.last().unwrap();
    assert!(nudge.0 == "901" && nudge.1.contains("non joué") && !nudge.1.contains("forfait"), "{}", nudge.1);
}
