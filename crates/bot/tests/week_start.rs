use std::sync::{Arc, Mutex};

use jiff::Timestamp;
use splat_bot::divisions::GuildChannels;
use splat_bot::jobs::week_start::{ThreadGateway, announce_due, announce_tournaments, sync_members};
use splat_bot::messages::{Message, Messenger, ThreadMessenger};
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Default)]
struct Log {
    threads: Vec<(String, String)>,
    members: Vec<(String, String)>,
    posts: Vec<(String, String)>,
    /// Boutons des messages postés avec `post_message`, dans l'ordre.
    buttons: Vec<Vec<String>>,
}

/// Fils numérotés 900, 901… ; l'utilisateur `absent` est refusé comme un membre hors du serveur.
#[derive(Clone, Default)]
struct Fake {
    log: Arc<Mutex<Log>>,
    absent: Option<&'static str>,
}

impl Messenger for Fake {
    async fn post_to_channel(&self, channel_id: &str, msg: &Message) -> anyhow::Result<()> {
        self.log.lock().unwrap().posts.push((channel_id.into(), msg.content.clone()));
        Ok(())
    }
    async fn send_dm(&self, _: &str, _: &Message) -> anyhow::Result<()> {
        Ok(())
    }
}

impl ThreadMessenger for Fake {
    async fn post_message(&self, channel_id: &str, msg: &Message) -> anyhow::Result<String> {
        let mut log = self.log.lock().unwrap();
        log.posts.push((channel_id.into(), msg.content.clone()));
        log.buttons.push(msg.buttons.iter().map(|b| b.custom_id.clone()).collect());
        Ok((499 + log.buttons.len()).to_string())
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
    async fn create_private_thread(&self, channel_id: &str, name: &str) -> anyhow::Result<String> {
        let mut log = self.log.lock().unwrap();
        log.threads.push((channel_id.into(), name.into()));
        Ok((899 + log.threads.len()).to_string())
    }
    async fn add_member(&self, thread_id: &str, user_id: &str) -> anyhow::Result<()> {
        anyhow::ensure!(self.absent != Some(user_id), "Unknown Member");
        self.log.lock().unwrap().members.push((thread_id.into(), user_id.into()));
        Ok(())
    }
    async fn remove_member(&self, _: &str, _: &str) -> anyhow::Result<()> {
        unreachable!()
    }
}

/// Saison régulière : ses salons viennent de `division.created`, jamais d'ici.
struct NoChannels;

impl GuildChannels for NoChannels {
    async fn create_category(&self, _: &str, _: &str) -> anyhow::Result<String> {
        unreachable!()
    }
    async fn create_text(&self, _: &str, _: &str, _: &str) -> anyhow::Result<String> {
        unreachable!()
    }
    async fn exists(&self, _: &str) -> anyhow::Result<bool> {
        unreachable!()
    }
    async fn rename(&self, _: &str, _: &str) -> anyhow::Result<()> {
        unreachable!()
    }
}

fn at(s: &str) -> Timestamp {
    s.parse().unwrap()
}

struct W {
    db: PgPool,
    org: Uuid,
    season: Uuid,
    teams: [Uuid; 2],
    weeks: [Uuid; 2],
    m: Uuid,
}

async fn user(db: &PgPool, discord_id: &str) -> Uuid {
    sqlx::query_scalar("insert into users (discord_id, discord_username) values ($1, $1) returning id")
        .bind(discord_id)
        .fetch_one(db)
        .await
        .unwrap()
}

async fn join(w: &W, team: usize, discord_id: &str) {
    let u = user(&w.db, discord_id).await;
    sqlx::query("insert into roster_entries (organization_id, season_id, season_team_id, user_id) values ($1, $2, $3, $4)")
        .bind(w.org)
        .bind(w.season)
        .bind(w.teams[team])
        .bind(u)
        .execute(&w.db)
        .await
        .unwrap();
}

/// Saison `running` (Europe/Paris), division avec `#matchs-de-la-semaine` = 800 et un référent (99), semaine 1
/// régulière (lundi 4 janvier 2027, minuit à Paris) et semaine 2 de rattrapage ; un match en semaine 1 entre
/// « Les Pieuvres » (11, 12) et « Les Calamars » (21).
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
    let division: Uuid = sqlx::query_scalar("insert into divisions (organization_id, season_id, rank, name, weekly_channel_id) values ($1, $2, 1, 'D1', '800') returning id")
        .bind(org).bind(season).fetch_one(&db).await.unwrap();
    let mut weeks = [Uuid::nil(); 2];
    for (i, (start, end, kind)) in
        [("2027-01-03T23:00:00Z", "2027-01-10T22:59:59Z", "regular"), ("2027-01-10T23:00:00Z", "2027-01-17T22:59:59Z", "catchup")]
            .into_iter()
            .enumerate()
    {
        weeks[i] = sqlx::query_scalar("insert into weeks (organization_id, division_id, index, starts_at, ends_at, kind) values ($1, $2, $3, $4::timestamptz, $5::timestamptz, $6::week_kind) returning id")
            .bind(org).bind(division).bind(i as i32 + 1).bind(start).bind(end).bind(kind).fetch_one(&db).await.unwrap();
    }
    let mut teams = [Uuid::nil(); 2];
    for (i, name) in ["Les Pieuvres", "Les Calamars"].into_iter().enumerate() {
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
    }
    let m: Uuid = sqlx::query_scalar("insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id) values ($1, $2, $3, $3, $4, $5) returning id")
        .bind(org).bind(division).bind(weeks[0]).bind(teams[0]).bind(teams[1]).fetch_one(&db).await.unwrap();
    let staff = user(&db, "99").await;
    sqlx::query("insert into division_staff (organization_id, division_id, user_id) values ($1, $2, $3)")
        .bind(org)
        .bind(division)
        .bind(staff)
        .execute(&db)
        .await
        .unwrap();
    let w = W { db, org, season, teams, weeks, m };
    join(&w, 0, "11").await;
    join(&w, 0, "12").await;
    join(&w, 1, "21").await;
    w
}

async fn announce(w: &W, fake: &Fake, now: &str) -> usize {
    announce_due(&w.db, fake, &NoChannels, "https://ligue.test", at(now)).await.unwrap()
}

fn members(fake: &Fake) -> Vec<String> {
    fake.log.lock().unwrap().members.iter().map(|(_, u)| u.clone()).collect()
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn semaine_annoncee_une_seule_fois_et_fil_non_recree(db: PgPool) {
    let w = world(db).await;
    let fake = Fake::default();
    assert_eq!(announce(&w, &fake, "2027-01-04T08:00:00Z").await, 1);
    {
        let log = fake.log.lock().unwrap();
        assert_eq!(log.threads, [("800".to_string(), "Les Pieuvres vs Les Calamars — S1".to_string())]);
        let (thread, first) = &log.posts[0];
        assert_eq!(thread, "900");
        assert!(first.starts_with("**Semaine 1**, du lundi 4 janvier au dimanche 10 janvier."), "{first}");
        assert!(first.contains("Configuration de jeu à venir."), "{first}");
        assert!(first.ends_with(&format!("https://ligue.test/matchs/{}", w.m)), "{first}");
        let (channel, annonce) = &log.posts[1];
        assert_eq!(channel, "800");
        assert!(annonce.contains("**Les Pieuvres** – **Les Calamars** : à planifier · <#900>"), "{annonce}");
        assert_eq!(log.posts.len(), 2);
        // Seul le premier message porte des boutons : « Proposer un créneau » tant que le match est à planifier.
        assert_eq!(log.buttons, [vec![format!("v1:slot:propose:{}", w.m), format!("v1:postpone:request:{}", w.m)], vec![]]);
    }
    assert_eq!(members(&fake), ["11", "12", "21", "99"], "roster des deux équipes puis référent");
    let (thread, first): (Option<String>, Option<String>) =
        sqlx::query_as("select discord_thread_id, discord_first_message_id from matches where id = $1")
            .bind(w.m)
            .fetch_one(&w.db)
            .await
            .unwrap();
    assert_eq!((thread.as_deref(), first.as_deref()), (Some("900"), Some("500")));

    assert_eq!(announce(&w, &fake, "2027-01-04T08:01:00Z").await, 0, "deuxième passage");
    let log = fake.log.lock().unwrap();
    assert_eq!((log.threads.len(), log.posts.len()), (1, 2));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn semaine_pas_commencee_ou_saison_non_running_ignoree(db: PgPool) {
    let w = world(db).await;
    let fake = Fake::default();
    assert_eq!(announce(&w, &fake, "2027-01-03T22:59:59Z").await, 0, "dimanche 23:59:59 à Paris");
    assert_eq!(announce(&w, &fake, "2027-01-20T08:00:00Z").await, 0, "semaines finies jamais rattrapées");
    sqlx::query("update seasons set status = 'finished'").execute(&w.db).await.unwrap();
    assert_eq!(announce(&w, &fake, "2027-01-04T08:00:00Z").await, 0);
    let log = fake.log.lock().unwrap();
    assert!(log.threads.is_empty() && log.posts.is_empty());
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn match_reporte_liste_sans_avis_dans_son_fil(db: PgPool) {
    let w = world(db).await;
    let fake = Fake::default();
    announce(&w, &fake, "2027-01-04T08:00:00Z").await;
    sqlx::query("update matches set week_id = $2, scheduled_at = '2027-01-12T20:00:00Z' where id = $1")
        .bind(w.m)
        .bind(w.weeks[1])
        .execute(&w.db)
        .await
        .unwrap();
    assert_eq!(announce(&w, &fake, "2027-01-11T00:00:00Z").await, 1);
    let log = fake.log.lock().unwrap();
    assert_eq!(log.threads.len(), 1, "fil non recréé");
    let new: Vec<_> = log.posts[2..].to_vec();
    // L'avis de report est posté à la décision (#89, `postponement.decided`), pas au début du rattrapage.
    assert_eq!(new.len(), 1, "{new:?}");
    assert_eq!(new[0].0, "800");
    assert!(new[0].1.starts_with("**Rattrapage** (du lundi 11 janvier au dimanche 17 janvier)"), "{}", new[0].1);
    assert!(new[0].1.contains(": mardi 12 janvier à 21h00 · <#900>"), "{}", new[0].1);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn membre_absent_du_serveur_ignore_puis_arrivee_ajoutee_par_thread_members(db: PgPool) {
    let w = world(db).await;
    let fake = Fake { absent: Some("21"), ..Fake::default() };
    assert_eq!(announce(&w, &fake, "2027-01-04T08:00:00Z").await, 1, "un refus ne bloque pas l'annonce");
    assert_eq!(members(&fake), ["11", "12", "99"]);

    join(&w, 1, "22").await;
    sqlx::query("update roster_entries set left_at = now() where user_id = (select id from users where discord_id = '12')")
        .execute(&w.db)
        .await
        .unwrap();
    let fake = Fake::default();
    assert_eq!(sync_members(&w.db, &fake, at("2027-01-06T12:00:00Z")).await.unwrap(), 4);
    assert_eq!(members(&fake), ["11", "21", "22", "99"], "arrivée ajoutée, départ non réinvité");
    assert!(fake.log.lock().unwrap().members.iter().all(|(t, _)| t == "900"));

    let fake = Fake::default();
    assert_eq!(sync_members(&w.db, &fake, at("2027-01-11T12:00:00Z")).await.unwrap(), 0, "semaine terminée");
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn match_ajoute_apres_l_annonce_recoit_son_fil(db: PgPool) {
    let w = world(db).await;
    let fake = Fake::default();
    announce(&w, &fake, "2027-01-04T08:00:00Z").await;
    // Tour de playoffs créé en cours de semaine (`advance_playoffs`) : même semaine, sans fil.
    let late: Uuid = sqlx::query_scalar("insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id) select organization_id, division_id, week_id, week_id, team_b_id, team_a_id from matches where id = $1 returning id")
        .bind(w.m).fetch_one(&w.db).await.unwrap();
    assert_eq!(announce(&w, &fake, "2027-01-06T08:00:00Z").await, 1);
    {
        let log = fake.log.lock().unwrap();
        assert_eq!(log.threads.len(), 2);
        assert_eq!(log.threads[1].1, "Les Calamars vs Les Pieuvres — S1");
        let annonce = &log.posts.last().unwrap();
        assert_eq!(annonce.0, "800");
        assert!(annonce.1.contains("**Les Calamars** – **Les Pieuvres** : à planifier · <#901>"), "{}", annonce.1);
        assert!(!annonce.1.contains("<#900>"), "match déjà annoncé non répété : {}", annonce.1);
    }
    let thread: Option<String> =
        sqlx::query_scalar("select discord_thread_id from matches where id = $1").bind(late).fetch_one(&w.db).await.unwrap();
    assert_eq!(thread.as_deref(), Some("901"));
    assert_eq!(announce(&w, &fake, "2027-01-06T08:01:00Z").await, 0, "plus rien à faire");
}

/// Créneau proposé sur le site avant la création du fil (son événement n'a trouvé aucun fil) : posté après le premier
/// message, avec ses boutons.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn creneau_propose_avant_le_fil_poste_a_sa_creation(db: PgPool) {
    let w = world(db).await;
    let captain: Uuid =
        sqlx::query_scalar("update roster_entries set is_captain = true where user_id = (select id from users where discord_id = '11') returning user_id")
            .fetch_one(&w.db)
            .await
            .unwrap();
    let slot = splat_db::slots::propose_slot(
        &w.db,
        w.m,
        captain,
        at("2027-01-06T20:00:00Z"),
        at("2027-01-02T10:00:00Z"),
        splat_db::bot_events::Origin::Site,
    )
    .await
    .unwrap();
    let fake = Fake::default();
    assert_eq!(announce(&w, &fake, "2027-01-04T08:00:00Z").await, 1);
    {
        let log = fake.log.lock().unwrap();
        assert_eq!(log.posts[1], ("900".into(), "**Les Pieuvres** propose le mercredi 6 janvier à 21h00.".into()));
        assert_eq!(log.buttons[1], [format!("v1:slot:accept:{slot}"), format!("v1:slot:withdraw:{slot}")]);
        assert_eq!(log.posts[2].0, "800", "annonce après les messages du fil");
    }
    let id: Option<String> = sqlx::query_scalar("select discord_message_id from slot_proposals where id = $1")
        .bind(slot)
        .fetch_one(&w.db)
        .await
        .unwrap();
    assert_eq!(id.as_deref(), Some("501"));
}

/// 18 matchs aux noms les plus longs : plusieurs messages, tous les matchs cités une fois, aucun message tronqué.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn longue_annonce_decoupee(db: PgPool) {
    let w = world(db).await;
    // 32 caractères, tous échappés par `neutralize`.
    sqlx::query("update teams set name = rpad(case name when 'Les Pieuvres' then '*' else '_' end, 32, '*')")
        .execute(&w.db)
        .await
        .unwrap();
    sqlx::query("insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id) select organization_id, division_id, week_id, week_id, team_a_id, team_b_id from matches, generate_series(1, 17) where id = $1")
        .bind(w.m).execute(&w.db).await.unwrap();
    let fake = Fake::default();
    assert_eq!(announce(&w, &fake, "2027-01-04T08:00:00Z").await, 1);
    let log = fake.log.lock().unwrap();
    let posts: Vec<&String> = log.posts.iter().filter(|(c, _)| c == "800").map(|(_, t)| t).collect();
    assert!(posts.len() > 1);
    assert!(posts.iter().all(|t| t.chars().count() < 2000 && t.starts_with("**Semaine 1**") && t.ends_with('>')), "{posts:?}");
    for thread in 900..918 {
        assert_eq!(posts.iter().filter(|t| t.contains(&format!("<#{thread}>"))).count(), 1, "{thread}");
    }
}

/// Semaine annoncée avant la migration 0020 : ses lignes reprises, sans message connu, ne relancent rien.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn semaine_annoncee_avant_la_table_des_annonces(db: PgPool) {
    let w = world(db).await;
    sqlx::query("update weeks set announced_at = now() where id = $1").bind(w.weeks[0]).execute(&w.db).await.unwrap();
    sqlx::query("update matches set discord_thread_id = '900'").execute(&w.db).await.unwrap();
    let sql = include_str!("../../db/migrations/0020_week_announcements.sql");
    let backfill = &sql[sql.find("INSERT INTO").unwrap()..];
    sqlx::query(backfill).execute(&w.db).await.unwrap();
    assert_eq!(announce(&w, &Fake::default(), "2027-01-04T08:00:00Z").await, 0);
}

/// Tournoi (#266) : ses tours sont annoncés à part, le fil du match suivant s'ouvre dès sa création.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn tournoi_match_suivant_annonce_aussitot(db: PgPool) {
    let w = world(db).await;
    sqlx::query("update seasons set kind = 'tournament', starts_at = '2027-01-04T13:00:00Z'").execute(&w.db).await.unwrap();
    sqlx::query("update weeks set starts_at = '2027-01-04T13:00:00Z'").execute(&w.db).await.unwrap();
    let fake = Fake::default();
    let tour = |now: &'static str| {
        let (db, fake) = (w.db.clone(), fake.clone());
        async move { announce_tournaments(&db, &fake, &NoChannels, "https://ligue.test", at(now)).await.unwrap() }
    };
    assert_eq!(tour("2027-01-04T11:59:00Z").await, 0, "plus d'une heure avant");
    assert_eq!(announce(&w, &fake, "2027-01-04T12:30:00Z").await, 0, "jamais annoncé par la tâche des semaines");
    assert!(tour("2027-01-04T12:00:00Z").await >= 1);
    let opened = fake.log.lock().unwrap().threads.len();
    assert!(opened > 0 && fake.log.lock().unwrap().threads.iter().all(|t| t.1.ends_with("— tour 1")));
    assert_eq!(tour("2027-01-04T12:01:00Z").await, 0, "déjà fait");
    // Un match créé pendant le tournoi : son fil au passage suivant, sans délai d'une heure.
    sqlx::query(
        "insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id, status, scheduled_at)
         select organization_id, division_id, week_id, week_id, team_a_id, team_b_id, 'scheduled', '2027-01-04T14:00:00Z'
         from matches limit 1",
    )
    .execute(&w.db)
    .await
    .unwrap();
    assert_eq!(tour("2027-01-04T14:00:05Z").await, 1);
    assert_eq!(fake.log.lock().unwrap().threads.len(), opened + 1);
    let posts = fake.log.lock().unwrap().posts.clone();
    assert!(posts.iter().any(|p| p.1.contains("Tour 1") && !p.1.contains("emaine")), "{posts:?}");
    // Tour suivant : « vous pouvez commencer », capitaines mentionnés dans leur fil.
    sqlx::query("update roster_entries set is_captain = true where user_id = (select id from users where discord_id = '11')")
        .execute(&w.db)
        .await
        .unwrap();
    sqlx::query("update weeks set starts_at = '2027-01-04T13:00:00Z' where id = $1")
        .bind(w.weeks[1])
        .execute(&w.db)
        .await
        .unwrap();
    sqlx::query("update matches set week_id = $1, discord_thread_id = null where id = $2")
        .bind(w.weeks[1])
        .bind(w.m)
        .execute(&w.db)
        .await
        .unwrap();
    assert_eq!(tour("2027-01-04T15:00:00Z").await, 1);
    let posts = fake.log.lock().unwrap().posts.clone();
    let ready = |p: &&(String, String)| p.1.contains("Tour 2") && p.1.contains("vous pouvez commencer");
    assert!(posts.iter().filter(ready).any(|p| p.0 != "800" && p.1.starts_with("<@11>")), "{posts:?}");
    assert!(posts.iter().filter(ready).any(|p| p.0 == "800"), "annonce dans le salon : {posts:?}");
}
