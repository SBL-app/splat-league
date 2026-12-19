use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use jiff::Timestamp;
use splat_bot::announcements::Env;
use splat_bot::events::{Registry, process_batch};
use splat_bot::interactions::{Action, Input, Reply, handle};
use splat_bot::messages::{Message, Messenger, ThreadMessenger};
use splat_bot::slots::{ACCEPTED, DATE_FIELD, INVALID_SLOT, TIME_FIELD};
use splat_db::bot_events::Origin;
use splat_db::slots::{accept_slot, propose_slot};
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
    fn pins(&self) -> (Vec<String>, Vec<String>) {
        let log = self.0.lock().unwrap();
        (log.pins.clone(), log.unpins.clone())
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

/// Semaine 1 du lundi 4 janvier 2027 (Europe/Paris), match « Les Pieuvres » (capitaine 11, membre 12) – « Les Calamars »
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

    async fn propose(&self, who: &str, date: &str, time: &str) -> Reply {
        self.submit(who, Action::SlotModal(self.m), &[(DATE_FIELD, date), (TIME_FIELD, time)]).await
    }

    async fn slots(&self) -> Vec<(Uuid, Option<String>)> {
        sqlx::query_as("select id, discord_message_id from slot_proposals order by created_at, id")
            .fetch_all(&self.db)
            .await
            .unwrap()
    }

    async fn user_id(&self, discord_id: &str) -> Uuid {
        sqlx::query_scalar("select id from users where discord_id = $1").bind(discord_id).fetch_one(&self.db).await.unwrap()
    }

    /// Traite la file d'événements avec les gestionnaires du fil ; renvoie le nombre d'événements examinés.
    async fn process_events(&self) -> usize {
        let mut handlers = Registry::new();
        let env = Env { db: self.db.clone(), discord: self.gw.clone(), site_url: String::new() };
        splat_bot::slots::register(&mut handlers, Arc::new(env));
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

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn proposition_puis_acceptation_par_l_adversaire(db: PgPool) {
    let w = world(db).await;
    let Reply::Modal(modal) = w.click("11", Action::ProposeSlot(w.m)).await else { panic!("modale attendue") };
    assert_eq!(modal.custom_id, Action::SlotModal(w.m).custom_id());
    assert_eq!(ephemeral(w.click("12", Action::ProposeSlot(w.m)).await), "Pas capitaine de l'équipe.");

    assert_eq!(w.propose("11", "06/01", "21h").await, Reply::Done);
    assert_eq!(w.propose("11", "07/01", "21:30").await, Reply::Done);
    let slots = w.slots().await;
    let posts = w.gw.posts();
    assert_eq!(posts.len(), 2);
    assert_eq!(posts[0].channel, THREAD);
    assert_eq!(posts[0].content, "**Les Pieuvres** propose le mercredi 6 janvier à 21h00.");
    assert_eq!(posts[0].buttons, [Action::AcceptSlot(slots[0].0).custom_id(), Action::WithdrawSlot(slots[0].0).custom_id()]);
    assert_eq!(slots.iter().map(|s| s.1.clone().unwrap()).collect::<Vec<_>>(), ["1000", "1001"]);

    // La même équipe ne peut pas accepter son propre créneau.
    assert_eq!(ephemeral(w.click("11", Action::AcceptSlot(slots[0].0)).await), "Pas capitaine de l'équipe adverse.");
    assert_eq!(ephemeral(w.click("21", Action::AcceptSlot(slots[0].0)).await), ACCEPTED);
    // L'annonce vient du gestionnaire de `slot.accepted`, quelle que soit l'origine ; les propositions faites depuis
    // le bot ne sont pas reproduites.
    assert_eq!(w.gw.posts().len(), 2);
    assert_eq!(w.process_events().await, 3);

    let posts = w.gw.posts();
    assert_eq!(posts.len(), 3);
    assert_eq!(posts[2].content, "Match fixé au mercredi 6 janvier à 21h00.");
    assert_eq!(w.gw.pins(), (vec!["1002".to_string()], vec![]));
    let edits = w.gw.edits();
    let edited = |id: &str| edits.iter().find(|e| e.id == id).unwrap().clone();
    assert!(edited("1000").content.ends_with("Accepté.") && edited("1000").buttons.is_empty());
    assert!(edited("1001").content.ends_with("Retiré.") && edited("1001").buttons.is_empty());
    // Premier message : contenu inchangé (vide), « Saisir le score » (#88) remplace « Proposer un créneau », « Demander un
    // report » reste.
    let buttons = vec![Action::ScoreStart(w.m).custom_id(), Action::RequestPostponement(w.m).custom_id()];
    assert_eq!(edited(FIRST), Sent { channel: THREAD.into(), id: FIRST.into(), content: String::new(), buttons });

    // Rejeu de toute la file (crash avant `processed_at`) : rien de plus dans le fil.
    sqlx::query("update bot_events set processed_at = null").execute(&w.db).await.unwrap();
    assert_eq!(w.process_events().await, 3);
    assert_eq!(w.gw.posts().len(), 3);
    assert!(w.gw.edits().is_empty());
    assert_eq!(w.gw.pins().0.len(), 1);

    assert_eq!(ephemeral(w.click("11", Action::ProposeSlot(w.m)).await), "Ce match n'est pas planifiable dans cet état.");
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn creneau_hors_semaine_ou_illisible(db: PgPool) {
    let w = world(db).await;
    assert_eq!(
        ephemeral(w.propose("11", "12/01", "21h").await),
        "Le créneau doit tomber dans la semaine du match, dans le futur."
    );
    assert_eq!(ephemeral(w.propose("11", "31/02", "21h").await), INVALID_SLOT);
    assert_eq!(ephemeral(w.propose("12", "06/01", "21h").await), "Pas capitaine de l'équipe.");
    assert!(w.slots().await.is_empty() && w.gw.posts().is_empty());
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn retrait_par_l_auteur(db: PgPool) {
    let w = world(db).await;
    w.propose("11", "06/01", "21h").await;
    let slot = w.slots().await[0].0;
    assert_eq!(ephemeral(w.click("21", Action::WithdrawSlot(slot)).await), "Seul l'auteur peut retirer ce créneau.");
    assert_eq!(w.click("11", Action::WithdrawSlot(slot)).await, Reply::Done);
    let edits = w.gw.edits();
    assert_eq!(edits.len(), 1);
    assert_eq!(edits[0].content, "~~**Les Pieuvres** propose le mercredi 6 janvier à 21h00.~~ Retiré.");
    assert_eq!(ephemeral(w.click("21", Action::AcceptSlot(slot)).await), "Créneau plus ouvert ou dépassé.");
}

/// Proposition et acceptation faites sur le site : un seul message chacune dans le fil, même rejouées.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn actions_du_site_publiees_dans_le_fil(db: PgPool) {
    let w = world(db).await;
    let now: Timestamp = NOW.parse().unwrap();
    let (a, b) = (w.user_id("11").await, w.user_id("21").await);
    let slot = propose_slot(&w.db, w.m, a, "2027-01-06T20:00:00Z".parse().unwrap(), now, Origin::Site).await.unwrap();
    assert_eq!(w.process_events().await, 1);
    let posts = w.gw.posts();
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].content, "**Les Pieuvres** propose le mercredi 6 janvier à 21h00.");
    assert_eq!(posts[0].buttons.len(), 2);

    // Rejeu (crash avant `processed_at`) : le créneau a déjà son message.
    sqlx::query("update bot_events set processed_at = null").execute(&w.db).await.unwrap();
    assert_eq!(w.process_events().await, 1);
    assert_eq!(w.gw.posts().len(), 1);

    accept_slot(&w.db, slot, b, now, Origin::Site).await.unwrap();
    assert_eq!(w.process_events().await, 1);
    let posts = w.gw.posts();
    assert_eq!(posts.len(), 2);
    assert_eq!(posts[1].content, "Match fixé au mercredi 6 janvier à 21h00.");
    assert_eq!(w.gw.pins(), (vec!["1001".to_string()], vec![]));
    let edits = w.gw.edits();
    assert!(edits.iter().any(|e| e.id == "1000" && e.buttons.is_empty()));
    let buttons = [Action::ScoreStart(w.m).custom_id(), Action::RequestPostponement(w.m).custom_id()];
    assert!(edits.iter().any(|e| e.id == FIRST && e.buttons == buttons));

    // Rejeu de `slot.accepted` : l'heure est déjà annoncée.
    sqlx::query("update bot_events set processed_at = null where kind = 'slot.accepted'").execute(&w.db).await.unwrap();
    assert_eq!(w.process_events().await, 1);
    assert_eq!(w.gw.posts().len(), 2);
    assert_eq!(w.gw.pins().0.len(), 1);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn heure_fixee_par_le_staff(db: PgPool) {
    let w = world(db).await;
    let staff = user(&w.db, "99").await;
    splat_db::slots::staff_set_schedule(&w.db, w.m, "2027-02-15T18:00:00Z".parse().unwrap(), staff).await.unwrap();
    assert_eq!(w.process_events().await, 1);
    let posts = w.gw.posts();
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].content, "Match fixé au lundi 15 février à 19h00.");

    // Rejeu : rien. Nouvelle heure : réannoncée, l'ancienne annonce désépinglée.
    sqlx::query("update bot_events set processed_at = null").execute(&w.db).await.unwrap();
    assert_eq!(w.process_events().await, 1);
    assert_eq!(w.gw.posts().len(), 1);
    splat_db::slots::staff_set_schedule(&w.db, w.m, "2027-02-16T18:00:00Z".parse().unwrap(), staff).await.unwrap();
    assert_eq!(w.process_events().await, 1);
    let posts = w.gw.posts();
    assert_eq!(posts.len(), 2);
    assert_eq!(posts[1].content, "Match fixé au mardi 16 février à 19h00.");
    assert_eq!(w.gw.pins(), (vec!["1000".to_string(), "1001".to_string()], vec!["1000".to_string()]));
}
