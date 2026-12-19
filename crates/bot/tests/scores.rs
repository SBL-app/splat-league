use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use splat_bot::announcements::Env;
use splat_bot::events::{Registry, process_batch};
use splat_bot::interactions::{Action, Input, Reply, handle};
use splat_bot::messages::{Message, Messenger, ThreadMessenger};
use splat_bot::scores::{CANCELLED, CONTESTED, REASON_FIELD, SUBMITTED, VALIDATED};
use splat_core::Side;
use splat_db::scores::{auto_validate_scores, submit_score};
use sqlx::PgPool;
use tokio::sync::watch;
use uuid::Uuid;

/// Message posté ou modifié : salon, message, contenu, `custom_id` des boutons.
#[derive(Debug, Clone, PartialEq)]
struct Sent {
    channel: String,
    id: String,
    content: String,
    buttons: Vec<String>,
}

#[derive(Default)]
struct Log {
    posts: Vec<Sent>,
    edits: Vec<Sent>,
    pins: Vec<String>,
    unpins: Vec<String>,
    /// Discord en panne : `post_message` échoue.
    down: bool,
}

/// Messages numérotés 1000, 1001…
#[derive(Clone, Default)]
struct Fake(Arc<Mutex<Log>>);

fn sent(channel: &str, id: &str, msg: &Message) -> Sent {
    Sent {
        channel: channel.into(),
        id: id.into(),
        content: msg.content.clone(),
        buttons: msg.buttons.iter().map(|b| b.custom_id.clone()).collect(),
    }
}

impl Messenger for Fake {
    async fn post_to_channel(&self, channel_id: &str, msg: &Message) -> anyhow::Result<()> {
        self.post_message(channel_id, msg).await.map(drop)
    }
    async fn send_dm(&self, _: &str, _: &Message) -> anyhow::Result<()> {
        Ok(())
    }
}

impl ThreadMessenger for Fake {
    async fn post_message(&self, channel_id: &str, msg: &Message) -> anyhow::Result<String> {
        let mut log = self.0.lock().unwrap();
        anyhow::ensure!(!log.down, "Discord en panne");
        let id = (1000 + log.posts.len()).to_string();
        log.posts.push(sent(channel_id, &id, msg));
        Ok(id)
    }
    async fn edit_message(&self, channel_id: &str, message_id: &str, msg: &Message) -> anyhow::Result<()> {
        self.0.lock().unwrap().edits.push(sent(channel_id, message_id, msg));
        Ok(())
    }
    async fn pin_message(&self, _: &str, message_id: &str) -> anyhow::Result<()> {
        self.0.lock().unwrap().pins.push(message_id.into());
        Ok(())
    }
    async fn unpin_message(&self, _: &str, message_id: &str) -> anyhow::Result<()> {
        self.0.lock().unwrap().unpins.push(message_id.into());
        Ok(())
    }
}

impl Fake {
    fn posts(&self) -> Vec<Sent> {
        self.0.lock().unwrap().posts.clone()
    }
    fn edits(&self) -> Vec<Sent> {
        std::mem::take(&mut self.0.lock().unwrap().edits)
    }
    fn set_down(&self, down: bool) {
        self.0.lock().unwrap().down = down;
    }
}

const NOW: &str = "2027-01-02T10:00:00Z";
const THREAD: &str = "900";
const FIRST: &str = "500";

struct W {
    db: PgPool,
    m: Uuid,
    gw: Fake,
}

async fn user(db: &PgPool, discord_id: &str) -> Uuid {
    sqlx::query_scalar("insert into users (discord_id, discord_username) values ($1, $1) returning id")
        .bind(discord_id)
        .fetch_one(db)
        .await
        .unwrap()
}

/// Semaine 1 du lundi 4 janvier 2027 (Europe/Paris), cartes imposées (Défense de zone, Canyon aux colonnes), match fixé
/// « Les Pieuvres » (capitaine 11, membre 12) – « Les Calamars » (capitaine 21), fil 900 dont le premier message est 500.
async fn world(db: PgPool) -> W {
    let org: Uuid = sqlx::query_scalar("insert into organizations (discord_guild_id, name) values ('1', 'Org') returning id")
        .fetch_one(&db)
        .await
        .unwrap();
    let league: Uuid = sqlx::query_scalar("insert into leagues (organization_id, name) values ($1, 'L') returning id")
        .bind(org)
        .fetch_one(&db)
        .await
        .unwrap();
    let season: Uuid = sqlx::query_scalar("insert into seasons (organization_id, league_id, name, status, first_monday) values ($1, $2, 'S1', 'running', '2027-01-04') returning id")
        .bind(org).bind(league).fetch_one(&db).await.unwrap();
    let division: Uuid = sqlx::query_scalar(
        "insert into divisions (organization_id, season_id, rank, name) values ($1, $2, 1, 'D1') returning id",
    )
    .bind(org)
    .bind(season)
    .fetch_one(&db)
    .await
    .unwrap();
    let week: Uuid = sqlx::query_scalar("insert into weeks (organization_id, division_id, index, starts_at, ends_at, kind) values ($1, $2, 1, '2027-01-03T23:00:00Z', '2027-01-10T22:59:59Z', 'regular') returning id")
        .bind(org).bind(division).fetch_one(&db).await.unwrap();
    let mut teams = [Uuid::nil(); 2];
    for (i, (name, members)) in
        [("Les Pieuvres", &[("11", true), ("12", false)][..]), ("Les Calamars", &[("21", true)][..])].into_iter().enumerate()
    {
        let t: Uuid = sqlx::query_scalar("insert into teams (organization_id, name) values ($1, $2) returning id")
            .bind(org)
            .bind(name)
            .fetch_one(&db)
            .await
            .unwrap();
        teams[i] = sqlx::query_scalar(
            "insert into season_teams (organization_id, season_id, team_id, division_id) values ($1, $2, $3, $4) returning id",
        )
        .bind(org)
        .bind(season)
        .bind(t)
        .bind(division)
        .fetch_one(&db)
        .await
        .unwrap();
        for (discord_id, captain) in members {
            let u = user(&db, discord_id).await;
            sqlx::query("insert into roster_entries (organization_id, season_id, season_team_id, user_id, is_captain) values ($1, $2, $3, $4, $5)")
                .bind(org).bind(season).bind(teams[i]).bind(u).bind(captain).execute(&db).await.unwrap();
        }
    }
    for n in 1..=7 {
        sqlx::query(
            "insert into week_games (organization_id, week_id, number, mode, stage) values ($1, $2, $3, 'SZ', 'scorch-gorge')",
        )
        .bind(org)
        .bind(week)
        .bind(n)
        .execute(&db)
        .await
        .unwrap();
    }
    let m: Uuid = sqlx::query_scalar("insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id, discord_thread_id, discord_first_message_id, status, scheduled_at) values ($1, $2, $3, $3, $4, $5, $6, $7, 'scheduled', '2027-01-06T20:00:00Z') returning id")
        .bind(org).bind(division).bind(week).bind(teams[0]).bind(teams[1]).bind(THREAD).bind(FIRST).fetch_one(&db).await.unwrap();
    W { db, m, gw: Fake::default() }
}

impl W {
    async fn click(&self, who: &str, action: Action) -> Reply {
        self.submit(who, action, &[]).await
    }

    async fn submit(&self, who: &str, action: Action, fields: &[(&str, &str)]) -> Reply {
        let input = Input {
            action,
            discord_id: who.into(),
            discord_username: who.into(),
            fields: fields.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<HashMap<_, _>>(),
            now: NOW.parse().unwrap(),
        };
        handle(&self.db, &self.gw, &input).await.unwrap()
    }

    async fn user_id(&self, discord_id: &str) -> Uuid {
        sqlx::query_scalar("select id from users where discord_id = $1").bind(discord_id).fetch_one(&self.db).await.unwrap()
    }

    /// Traite la file d'événements avec les gestionnaires du fil ; renvoie le nombre d'événements examinés.
    async fn process_events(&self) -> usize {
        let mut handlers = Registry::new();
        let env = Env { db: self.db.clone(), discord: self.gw.clone(), site_url: String::new() };
        splat_bot::scores::register(&mut handlers, Arc::new(env));
        let (_tx, stop) = watch::channel(false);
        process_batch(&self.db, &handlers, &stop).await.unwrap()
    }
}

fn ephemeral(r: Reply) -> String {
    match r {
        Reply::Ephemeral(text) => text,
        other => panic!("réponse éphémère attendue : {other:?}"),
    }
}

fn update(r: Reply) -> Message {
    match r {
        Reply::Update(m) => m,
        other => panic!("mise à jour attendue : {other:?}"),
    }
}

fn ids(m: &Message) -> Vec<String> {
    m.buttons.iter().map(|b| b.custom_id.clone()).collect()
}

impl W {
    async fn contest(&self, who: &str, reason: &str) -> Reply {
        self.submit(who, Action::ContestModal(self.m), &[(REASON_FIELD, reason)]).await
    }

    async fn status(&self) -> String {
        sqlx::query_scalar("select status::text from matches where id = $1").bind(self.m).fetch_one(&self.db).await.unwrap()
    }
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn saisie_jusqu_a_4_1_puis_validation(db: PgPool) {
    let w = world(db).await;
    assert_eq!(ephemeral(w.click("12", Action::ScoreStart(w.m)).await), "Pas capitaine de l'équipe.");
    let Reply::EphemeralMessage(first) = w.click("11", Action::ScoreStart(w.m)).await else {
        panic!("message éphémère attendu")
    };
    assert!(first.content.starts_with("Manche 1 — Défense de zone, Canyon aux colonnes : qui a gagné ?"), "{}", first.content);
    assert!(first.content.contains("Équipe A : **Les Pieuvres** · Équipe B : **Les Calamars**"));
    assert_eq!(
        ids(&first),
        [
            Action::ScoreGame(w.m, "A".into()).custom_id(),
            Action::ScoreGame(w.m, "B".into()).custom_id(),
            Action::ScoreCancel(w.m).custom_id()
        ]
    );

    // Une manche par clic : l'état est dans le `custom_id`.
    for done in ["A", "AB", "ABA"] {
        let step = update(w.click("11", Action::ScoreGame(w.m, done.into())).await);
        assert!(step.content.starts_with(&format!("Manche {} —", done.len() + 1)), "{}", step.content);
        assert_eq!(ids(&step)[0], Action::ScoreGame(w.m, format!("{done}A")).custom_id());
    }
    let recap = update(w.click("11", Action::ScoreGame(w.m, "ABAA".into())).await);
    assert!(recap.content.starts_with("Manche 5 —"));
    let recap = update(w.click("11", Action::ScoreGame(w.m, "ABAAA".into())).await);
    assert!(recap.content.starts_with("Récapitulatif :\n**Les Pieuvres** 4 – 1 **Les Calamars**"), "{}", recap.content);
    assert!(recap.content.contains("2. Défense de zone — Canyon aux colonnes : **Les Calamars**"));
    assert_eq!(ids(&recap), [Action::ScoreSubmit(w.m, "ABAAA".into()).custom_id(), Action::ScoreCancel(w.m).custom_id()]);

    assert_eq!(update(w.click("11", Action::ScoreSubmit(w.m, "ABAAA".into())).await), Message::new(SUBMITTED));
    assert_eq!(w.status().await, "awaiting_validation");
    // Le message public vient de la file.
    assert!(w.gw.posts().is_empty());
    assert_eq!(w.process_events().await, 1);
    let posts = w.gw.posts();
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].channel, THREAD);
    assert!(posts[0].content.starts_with("Score proposé :\n**Les Pieuvres** 4 – 1 **Les Calamars**"), "{}", posts[0].content);
    assert!(posts[0].content.contains("Saisi par **Les Pieuvres**."));
    assert!(
        posts[0].content.ends_with("Validation automatique le dimanche 3 janvier à 11h00 sans réponse."),
        "{}",
        posts[0].content
    );
    assert_eq!(posts[0].buttons, [Action::ConfirmScore(w.m).custom_id(), Action::ContestScore(w.m).custom_id()]);
    // « Saisir le score » quitte le premier message.
    assert_eq!(w.gw.edits(), [Sent { channel: THREAD.into(), id: FIRST.into(), content: String::new(), buttons: vec![] }]);

    // Rejeu (crash avant `processed_at`) : pas de second message.
    sqlx::query("update bot_events set processed_at = null").execute(&w.db).await.unwrap();
    assert_eq!(w.process_events().await, 1);
    assert_eq!(w.gw.posts().len(), 1);

    // L'équipe qui a saisi ne valide pas ; l'adversaire si : boutons retirés.
    assert_eq!(ephemeral(w.click("11", Action::ConfirmScore(w.m)).await), "Pas capitaine de l'équipe adverse.");
    let done = update(w.click("21", Action::ConfirmScore(w.m)).await);
    assert!(done.content.starts_with("**Les Pieuvres** 4 – 1 **Les Calamars**") && done.content.ends_with(VALIDATED));
    assert!(done.buttons.is_empty());
    assert_eq!(w.status().await, "validated");
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn annulation_et_soumission_refusee(db: PgPool) {
    let w = world(db).await;
    assert_eq!(update(w.click("11", Action::ScoreCancel(w.m)).await), Message::new(CANCELLED));
    assert_eq!(ephemeral(w.click("12", Action::ScoreSubmit(w.m, "AAAA".into())).await), "Pas capitaine de l'équipe.");
    assert_eq!(
        ephemeral(w.click("11", Action::ScoreSubmit(w.m, "AAA".into())).await),
        "Score invalide : aucune équipe n'a 4 manches."
    );
    // `custom_id` forgés : manche après la victoire (récapitulatif, puis refus), utilisateur hors des équipes.
    let recap = update(w.click("11", Action::ScoreGame(w.m, "AAAAB".into())).await);
    assert!(recap.content.starts_with("Récapitulatif :"), "{}", recap.content);
    assert_eq!(
        ephemeral(w.click("11", Action::ScoreSubmit(w.m, "AAAAB".into())).await),
        "Score invalide : manche jouée après la victoire."
    );
    assert_eq!(ephemeral(w.click("99", Action::ScoreSubmit(w.m, "AAAA".into())).await), "Pas capitaine de l'équipe.");
    assert_eq!(w.status().await, "scheduled");
    assert_eq!(w.process_events().await, 0);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn score_du_site_puis_contestation_avec_motif(db: PgPool) {
    let w = world(db).await;
    let cap_a = w.user_id("11").await;
    let games: Vec<_> = (1..=4).map(|n| (n, Side::B)).collect();
    submit_score(&w.db, w.m, cap_a, &games, NOW.parse().unwrap()).await.unwrap();
    // Discord en panne : l'annonce n'est pas perdue, la file la rejoue.
    w.gw.set_down(true);
    assert_eq!(w.process_events().await, 1);
    assert!(w.gw.posts().is_empty());
    w.gw.set_down(false);
    sqlx::query("update bot_events set available_at = now()").execute(&w.db).await.unwrap();
    assert_eq!(w.process_events().await, 1);
    let posts = w.gw.posts();
    assert_eq!(posts.len(), 1);
    assert!(posts[0].content.contains("**Les Pieuvres** 0 – 4 **Les Calamars**"));
    assert_eq!(posts[0].buttons, [Action::ConfirmScore(w.m).custom_id(), Action::ContestScore(w.m).custom_id()]);

    // Modale réservée au capitaine adverse.
    for who in ["11", "12", "99"] {
        assert_eq!(ephemeral(w.click(who, Action::ContestScore(w.m)).await), "Pas capitaine de l'équipe adverse.");
    }
    let Reply::Modal(modal) = w.click("21", Action::ContestScore(w.m)).await else { panic!("modale attendue") };
    assert_eq!(modal.custom_id, Action::ContestModal(w.m).custom_id());
    assert_eq!(ephemeral(w.contest("21", "  ").await), "La raison est obligatoire.");
    assert_eq!(ephemeral(w.contest("11", "non").await), "Pas capitaine de l'équipe adverse.");
    let done = update(w.contest("21", "manche 2 gagnée par nous").await);
    assert!(done.content.ends_with(CONTESTED) && done.buttons.is_empty());
    assert_eq!(w.status().await, "disputed");
    let reason: String =
        sqlx::query_scalar("select reason from disputes where match_id = $1").bind(w.m).fetch_one(&w.db).await.unwrap();
    assert_eq!(reason, "manche 2 gagnée par nous");
    assert_eq!(
        ephemeral(w.click("21", Action::ContestScore(w.m)).await),
        "Transition de statut interdite : le match n'attend pas de validation."
    );
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn resultat_definitif_retire_les_boutons_du_fil(db: PgPool) {
    let w = world(db).await;
    let cap_a = w.user_id("11").await;
    let games: Vec<_> = (1..=4).map(|n| (n, Side::A)).collect();
    submit_score(&w.db, w.m, cap_a, &games, NOW.parse().unwrap()).await.unwrap();
    assert_eq!(w.process_events().await, 1);
    assert_eq!(w.gw.posts().len(), 1);
    w.gw.edits();
    // Validation automatique (aucun clic) : `match.result_final` nettoie le fil, quoi qu'il advienne de l'annonce.
    assert_eq!(auto_validate_scores(&w.db, "2027-01-03T10:00:00Z".parse().unwrap()).await.unwrap(), [w.m]);
    w.process_events().await;
    let edits = w.gw.edits();
    let score = edits.iter().find(|e| e.id == "1000").expect("message du score modifié");
    assert!(score.buttons.is_empty() && score.content.ends_with(VALIDATED), "{}", score.content);
    assert!(score.content.starts_with("**Les Pieuvres** 4 – 0 **Les Calamars**"));
    assert!(edits.iter().any(|e| e.id == FIRST && e.buttons.is_empty()));
}
