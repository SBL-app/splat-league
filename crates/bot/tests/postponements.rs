//! Reports dans le fil de match (#89) : boutons, messages des événements, rejeu.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use jiff::Timestamp;
use splat_bot::announcements::Env;
use splat_bot::events::{Registry, process_batch};
use splat_bot::interactions::{Action, Input, Reply, handle};
use splat_bot::messages::{Message, Messenger, ThreadMessenger};
use splat_bot::postponements::{ANSWERED, NO_POSTPONE_KIND, REQUESTED};
use splat_db::postponements::{apply_deadline, decide_postponement, request_postponement, staff_postpone};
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
    /// Utilisateurs autorisés à être notifiés (`allowed_mentions`).
    users: Vec<String>,
}

#[derive(Default)]
struct Log {
    posts: Vec<Sent>,
    edits: Vec<Sent>,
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
        users: msg.users.clone(),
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
        let id = (1000 + log.posts.len()).to_string();
        log.posts.push(sent(channel_id, &id, msg));
        Ok(id)
    }
    async fn edit_message(&self, channel_id: &str, message_id: &str, msg: &Message) -> anyhow::Result<()> {
        self.0.lock().unwrap().edits.push(sent(channel_id, message_id, msg));
        Ok(())
    }
    async fn pin_message(&self, _: &str, _: &str) -> anyhow::Result<()> {
        Ok(())
    }
    async fn unpin_message(&self, _: &str, _: &str) -> anyhow::Result<()> {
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
}

const NOW: &str = "2027-01-05T10:00:00Z";
const AFTER: &str = "2027-01-11T08:00:00Z";
const THREAD: &str = "900";
const FIRST: &str = "500";
const CATCHUP: &str = "du lundi 11 janvier au dimanche 17 janvier";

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

/// Semaine 1 du lundi 4 janvier 2027 (Europe/Paris), rattrapage la semaine suivante, match « Les Pieuvres » (capitaine 11, membre 12) – « Les Calamars »
/// (capitaine 21), fil 900 dont le premier message est 500.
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
    sqlx::query("insert into weeks (organization_id, division_id, index, starts_at, ends_at, kind) values ($1, $2, 2, '2027-01-10T23:00:00Z', '2027-01-17T22:59:59Z', 'catchup')")
        .bind(org).bind(division).execute(&db).await.unwrap();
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
    let m: Uuid = sqlx::query_scalar("insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id, discord_thread_id, discord_first_message_id) values ($1, $2, $3, $3, $4, $5, $6, $7) returning id")
        .bind(org).bind(division).bind(week).bind(teams[0]).bind(teams[1]).bind(THREAD).bind(FIRST).fetch_one(&db).await.unwrap();
    W { db, m, gw: Fake::default() }
}

impl W {
    async fn click(&self, who: &str, action: Action) -> String {
        let input = Input {
            action,
            discord_id: who.into(),
            discord_username: who.into(),
            fields: HashMap::new(),
            now: NOW.parse().unwrap(),
        };
        match handle(&self.db, &self.gw, &input).await.unwrap() {
            Reply::Ephemeral(text) => text,
            other => panic!("réponse éphémère attendue : {other:?}"),
        }
    }

    async fn user_id(&self, discord_id: &str) -> Uuid {
        sqlx::query_scalar("select id from users where discord_id = $1").bind(discord_id).fetch_one(&self.db).await.unwrap()
    }

    async fn postponement(&self) -> Uuid {
        sqlx::query_scalar("select id from postponements order by created_at desc limit 1").fetch_one(&self.db).await.unwrap()
    }

    /// Traite la file avec les gestionnaires des reports ; renvoie le nombre d'événements examinés.
    async fn process_events(&self) -> usize {
        let mut handlers = Registry::new();
        let env = Env { db: self.db.clone(), discord: self.gw.clone(), site_url: String::new() };
        splat_bot::postponements::register(&mut handlers, Arc::new(env));
        let (_tx, stop) = watch::channel(false);
        process_batch(&self.db, &handlers, &stop).await.unwrap()
    }

    /// Rejeu de toute la file (crash avant `processed_at`) : aucun nouveau message.
    async fn replay_posts_nothing(&self) {
        let before = self.gw.posts().len();
        sqlx::query("update bot_events set processed_at = null, failed_at = null").execute(&self.db).await.unwrap();
        self.process_events().await;
        assert_eq!(self.gw.posts().len(), before, "rejeu : {:?}", &self.gw.posts()[before..]);
    }

    async fn use_quota(&self, discord_id: &str, n: usize) {
        for _ in 0..n {
            sqlx::query(
                "insert into postponements (organization_id, match_id, season_team_id, status)
                 select m.organization_id, m.id, r.season_team_id, 'approved' from matches m, roster_entries r
                 join users u on u.id = r.user_id where m.id = $1 and u.discord_id = $2",
            )
            .bind(self.m)
            .bind(discord_id)
            .execute(&self.db)
            .await
            .unwrap();
        }
    }

    fn last_post(&self) -> String {
        self.gw.posts().last().unwrap().content.clone()
    }
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn demande_accord_puis_validation_staff(db: PgPool) {
    let w = world(db).await;
    assert_eq!(w.click("12", Action::RequestPostponement(w.m)).await, "Pas capitaine de l'équipe.");
    assert_eq!(
        w.click("11", Action::RequestPostponement(w.m)).await,
        format!("{REQUESTED}\nReports restants pour ton équipe : 1 sur 2.")
    );
    // Le message vient du gestionnaire de `postponement.requested`, pas du clic.
    assert!(w.gw.posts().is_empty());
    assert_eq!(w.process_events().await, 1);
    let p = w.postponement().await;
    let posts = w.gw.posts();
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].channel, THREAD);
    assert_eq!(posts[0].content, "**Les Pieuvres** demande un report du match.\n<@21> : acceptez-vous ?");
    assert_eq!(posts[0].buttons, [Action::AcceptPostponement(p).custom_id(), Action::RefusePostponement(p).custom_id()]);
    assert_eq!(posts[0].users, ["21"]);

    // La demandeuse ne répond pas à sa propre demande.
    assert_eq!(w.click("11", Action::AcceptPostponement(p)).await, "Pas capitaine de l'équipe.");
    assert_eq!(w.click("21", Action::AcceptPostponement(p)).await, ANSWERED);
    assert_eq!(w.click("21", Action::RefusePostponement(p)).await, "Ce report n'est pas dans l'état attendu.");
    // `postponement.pending_staff` (salon staff, #91) n'a pas de gestionnaire ici : examiné, abandonné.
    assert_eq!(w.process_events().await, 2);
    assert_eq!(w.last_post(), "Report accepté par l'équipe adverse, en attente du staff.");
    let edits = w.gw.edits();
    assert!(edits.iter().any(|e| e.id == "1000" && e.buttons.is_empty() && e.content.ends_with("Accepté, en attente du staff.")));

    decide_postponement(&w.db, p, Uuid::new_v4(), true, NOW.parse().unwrap()).await.unwrap();
    assert_eq!(w.process_events().await, 1);
    assert_eq!(w.last_post(), format!("Report validé : match en semaine de rattrapage {CATCHUP}."));
    let edits = w.gw.edits();
    assert!(edits.iter().any(|e| e.id == "1000" && e.content.ends_with("Validé.")));
    // Match de nouveau à planifier, en rattrapage : « Proposer un créneau » revient, « Demander un report » disparaît.
    let first = edits.iter().find(|e| e.id == FIRST).unwrap();
    assert_eq!(first.buttons, [Action::ProposeSlot(w.m).custom_id()]);
    assert_eq!(w.gw.posts().len(), 3);

    w.replay_posts_nothing().await;
    assert_eq!(w.click("21", Action::RequestPostponement(w.m)).await, "Le match est déjà en semaine de rattrapage.");
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn refus_adverse_puis_quota_atteint(db: PgPool) {
    let w = world(db).await;
    w.click("11", Action::RequestPostponement(w.m)).await;
    w.process_events().await;
    let p = w.postponement().await;
    assert_eq!(w.click("21", Action::RefusePostponement(p)).await, ANSWERED);
    w.process_events().await;
    assert_eq!(w.last_post(), "Report refusé par l'équipe adverse.");
    assert!(w.gw.edits().iter().any(|e| e.id == "1000" && e.buttons.is_empty() && e.content.ends_with("Refusé.")));

    // Une demande en attente bloque la suivante ; un refus ne compte pas.
    w.click("11", Action::RequestPostponement(w.m)).await;
    w.process_events().await;
    let quota = "Quota de reports atteint ou report déjà en attente.";
    assert_eq!(
        w.click("11", Action::RequestPostponement(w.m)).await,
        format!("{quota}\nReports restants pour ton équipe : 1 sur 2.")
    );
    w.use_quota("21", 2).await;
    assert_eq!(
        w.click("21", Action::RequestPostponement(w.m)).await,
        format!("{quota}\nReports restants pour ton équipe : 0 sur 2.")
    );
    w.replay_posts_nothing().await;
}

/// Demande faite et refusée par le staff sur le site : mêmes messages, une seule fois même rejoués.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn actions_du_site_et_report_staff(db: PgPool) {
    let w = world(db).await;
    let now: Timestamp = NOW.parse().unwrap();
    let p = request_postponement(&w.db, w.m, w.user_id("21").await, now).await.unwrap();
    splat_db::postponements::respond_to_postponement(&w.db, p, w.user_id("11").await, true).await.unwrap();
    decide_postponement(&w.db, p, Uuid::new_v4(), false, now).await.unwrap();
    w.process_events().await;
    let posts: Vec<String> = w.gw.posts().into_iter().map(|p| p.content).collect();
    assert_eq!(
        posts,
        [
            // Déjà traitée quand le bot la poste : sans bouton ni mention.
            "**Les Calamars** demande un report du match. Refusé.",
            "Report accepté par l'équipe adverse, en attente du staff.",
            "Report refusé par le staff.",
        ]
    );
    assert!(w.gw.posts()[0].buttons.is_empty());
    w.replay_posts_nothing().await;

    staff_postpone(&w.db, w.m, Uuid::new_v4(), now).await.unwrap();
    w.process_events().await;
    assert_eq!(w.last_post(), format!("Report décidé par le staff : match en semaine de rattrapage {CATCHUP}."));
    w.replay_posts_nothing().await;
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn echeance_report_automatique(db: PgPool) {
    let w = world(db).await;
    // Demande postée puis rejetée sans événement (comme au passage en rattrapage) : l'échéance retire ses boutons.
    // En attente, elle aurait mis les Pieuvres hors quota (forfait).
    w.click("11", Action::RequestPostponement(w.m)).await;
    w.process_events().await;
    w.gw.edits();
    sqlx::query("update postponements set status = 'rejected'").execute(&w.db).await.unwrap();
    assert!(apply_deadline(&w.db, w.m, AFTER.parse().unwrap()).await.unwrap().is_some());
    w.process_events().await;
    assert_eq!(
        w.last_post(),
        format!("Échéance : report automatique, compté pour les deux équipes. Match en semaine de rattrapage {CATCHUP}.")
    );
    assert!(w.gw.edits().iter().any(|e| e.id == "1000" && e.buttons.is_empty()));
    w.replay_posts_nothing().await;
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn echeance_forfait(db: PgPool) {
    let w = world(db).await;
    w.use_quota("11", 2).await;
    assert!(apply_deadline(&w.db, w.m, AFTER.parse().unwrap()).await.unwrap().is_some());
    // `match.result_final` (#résultats, #91) n'a pas de gestionnaire ici.
    assert_eq!(w.process_events().await, 2);
    assert_eq!(w.gw.posts().len(), 1);
    assert_eq!(w.last_post(), "Échéance : forfait de **Les Pieuvres**.");
    // Match terminé : plus aucun bouton sur le premier message.
    assert!(w.gw.edits().iter().any(|e| e.id == FIRST && e.buttons.is_empty()));
    w.replay_posts_nothing().await;
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn echeance_decision_du_staff(db: PgPool) {
    let w = world(db).await;
    sqlx::query("update matches set status = 'scheduled', scheduled_at = '2027-01-06T20:00:00Z'").execute(&w.db).await.unwrap();
    assert!(apply_deadline(&w.db, w.m, AFTER.parse().unwrap()).await.unwrap().is_some());
    w.process_events().await;
    assert_eq!(w.gw.posts().len(), 1);
    assert_eq!(w.last_post(), "Échéance : décision du staff (match planifié mais non joué).");
    w.replay_posts_nothing().await;
}

/// Playoffs (et pré-saison) : la vraie raison du refus, pas « quota atteint ».
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn aucun_report_en_playoffs(db: PgPool) {
    let w = world(db).await;
    sqlx::query("update matches set kind = 'playoff', playoff_round = 1, playoff_position = 0").execute(&w.db).await.unwrap();
    assert_eq!(w.click("11", Action::RequestPostponement(w.m)).await, NO_POSTPONE_KIND);
    assert_eq!(w.click("12", Action::RequestPostponement(w.m)).await, "Pas capitaine de l'équipe.");
    assert!(w.process_events().await == 0 && w.gw.posts().is_empty());
    // Ni en playoffs ni en pré-saison, le premier message ne porte le bouton.
    for kind in ["playoff", "preseason"] {
        let round = (kind == "playoff").then_some(1);
        sqlx::query(
            "update matches set kind = $1::match_kind, playoff_round = $2, playoff_position = $2 - 1,
                     preseason_origin = case when $1 = 'preseason' then 'free'::match_origin end",
        )
        .bind(kind)
        .bind(round)
        .execute(&w.db)
        .await
        .unwrap();
        splat_bot::match_thread::refresh_first_message(&w.db, &w.gw, w.m).await.unwrap();
        assert_eq!(w.gw.edits().pop().unwrap().buttons, [Action::ProposeSlot(w.m).custom_id()], "{kind}");
    }
}

/// Match terminé entre l'accord et la décision : la validation devient sans objet, et le fil le dit.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn validation_sans_objet_si_le_match_est_termine(db: PgPool) {
    let w = world(db).await;
    w.click("11", Action::RequestPostponement(w.m)).await;
    let p = w.postponement().await;
    w.click("21", Action::AcceptPostponement(p)).await;
    w.process_events().await;
    sqlx::query("update matches set status = 'validated'").execute(&w.db).await.unwrap();
    decide_postponement(&w.db, p, Uuid::new_v4(), true, NOW.parse().unwrap()).await.unwrap();
    let payload: serde_json::Value =
        sqlx::query_scalar("select payload from bot_events where kind = 'postponement.decided'").fetch_one(&w.db).await.unwrap();
    assert_eq!((payload["approved"].as_bool(), payload["superseded"].as_bool()), (Some(false), Some(true)));
    w.process_events().await;
    assert_eq!(w.last_post(), "Report sans objet (match déjà déplacé ou terminé).");
    w.replay_posts_nothing().await;
}

/// « Accepter » sur un match terminé : refusé, rien n'arrive au staff ; « Refuser » libère toujours le quota.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn accord_refuse_si_le_match_est_termine(db: PgPool) {
    let w = world(db).await;
    w.click("11", Action::RequestPostponement(w.m)).await;
    let p = w.postponement().await;
    sqlx::query("update matches set status = 'validated'").execute(&w.db).await.unwrap();
    assert_eq!(w.click("21", Action::AcceptPostponement(p)).await, "Seul un match non planifié ou planifié peut être reporté.");
    let staff: i64 = sqlx::query_scalar("select count(*) from bot_events where kind = 'postponement.pending_staff'")
        .fetch_one(&w.db)
        .await
        .unwrap();
    assert_eq!(staff, 0);
    assert_eq!(w.click("21", Action::RefusePostponement(p)).await, ANSWERED);
}
