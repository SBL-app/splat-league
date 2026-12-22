//! Matchs libres (#226) : message aux capitaines défiés, fil et annonce du match accepté, sans doublon au rejeu.
//! Semaines publiées (#225) : fils et annonce, échange d'adversaires, changement de durée.
#[path = "../../db/tests/common/mod.rs"]
mod common;

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use common::{Seed, at};
use splat_bot::announcements::Env;
use splat_bot::challenges::{handle_accepted, handle_created, register};
use splat_bot::divisions::GuildChannels;
use splat_bot::events::{Registry, process_batch};
use splat_bot::jobs::reminders::{send_nudges, send_reminders};
use splat_bot::jobs::week_start::{ThreadGateway, announce_due, sync_members};
use splat_bot::messages::{Message, Messenger, ThreadMessenger};
use splat_db::bot_events::{BotEventRow, MAX_ATTEMPTS, Origin, claim_bot_events};
use splat_db::preseason::{
    PreseasonConfig, create_preseason, generate_week_draft, publish_week, set_preseason_config, swap_teams,
};
use splat_db::preseason_challenges::{accept_challenge, cancel_challenge, create_challenge};
use splat_db::preseason_placement::warn_unreachable_minimum;
use splat_db::seeding::save_first_seeding;
use splat_db::slots::propose_slot;
use uuid::Uuid;

#[derive(Default)]
struct Log {
    threads: Vec<(String, String)>,
    members: Vec<String>,
    /// (fil, utilisateur) présents en ce moment.
    inside: HashSet<(String, String)>,
    posts: Vec<(String, String, usize)>,
    dms: Vec<(String, String)>,
    channels: Vec<String>,
    /// Le prochain `post_message` échoue (panne Discord).
    fail_next_post: bool,
    /// Un `post_message` échoue après autant de réussites.
    fail_after: Option<usize>,
    /// (salon, message, contenu) réécrits.
    edits: Vec<(String, String, String)>,
    /// Serveur Discord introuvable : aucun salon ne peut être créé.
    no_guild: bool,
    /// Messages privés fermés.
    dms_closed: bool,
}

#[derive(Clone, Default)]
struct Fake(Arc<Mutex<Log>>);

impl Messenger for Fake {
    async fn post_to_channel(&self, channel: &str, msg: &Message) -> anyhow::Result<()> {
        self.post_message(channel, msg).await.map(drop)
    }
    async fn send_dm(&self, user: &str, msg: &Message) -> anyhow::Result<()> {
        let mut log = self.0.lock().unwrap();
        anyhow::ensure!(!log.dms_closed, "Cannot send messages to this user");
        log.dms.push((user.into(), msg.content.clone()));
        Ok(())
    }
}

impl ThreadMessenger for Fake {
    async fn post_message(&self, channel: &str, msg: &Message) -> anyhow::Result<String> {
        let mut log = self.0.lock().unwrap();
        anyhow::ensure!(!std::mem::take(&mut log.fail_next_post), "panne");
        match log.fail_after {
            Some(0) => {
                log.fail_after = None;
                anyhow::bail!("panne");
            }
            n => log.fail_after = n.map(|n| n - 1),
        }
        log.posts.push((channel.into(), msg.content.clone(), msg.buttons.len()));
        Ok((500 + log.posts.len()).to_string())
    }
    async fn edit_message(&self, channel: &str, id: &str, msg: &Message) -> anyhow::Result<()> {
        self.0.lock().unwrap().edits.push((channel.into(), id.into(), msg.content.clone()));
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
    async fn add_member(&self, thread: &str, user: &str) -> anyhow::Result<()> {
        let mut log = self.0.lock().unwrap();
        log.members.push(user.into());
        log.inside.insert((thread.into(), user.into()));
        Ok(())
    }
    async fn remove_member(&self, thread: &str, user: &str) -> anyhow::Result<()> {
        self.0.lock().unwrap().inside.remove(&(thread.into(), user.into()));
        Ok(())
    }
}

impl GuildChannels for Fake {
    async fn create_category(&self, _: &str, name: &str) -> anyhow::Result<String> {
        let mut log = self.0.lock().unwrap();
        anyhow::ensure!(!log.no_guild, "Unknown Guild");
        log.channels.push(name.into());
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

/// Sans salons possibles : échec explicite, abandon à `MAX_ATTEMPTS`, match toujours planifiable.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn sans_serveur_discord_echec_borne_et_match_jouable(db: sqlx::PgPool) {
    let w = world(db).await;
    let m = accept_challenge(&w.s.db, w.challenge().await, w.caps[1], at(NOW)).await.unwrap();
    w.fake.0.lock().unwrap().no_guild = true;
    let W { s, fake, env, caps, .. } = w;
    let mut handlers = Registry::new();
    register(&mut handlers, Arc::new(env), Arc::new(fake.clone()));
    let (_stop, rx) = tokio::sync::watch::channel(false);
    for _ in 0..MAX_ATTEMPTS + 2 {
        process_batch(&s.db, &handlers, &rx).await.unwrap();
        sqlx::query("update bot_events set available_at = now() - interval '1 second'").execute(&s.db).await.unwrap();
    }
    let (attempts, failed, error): (i32, bool, String) =
        sqlx::query_as("select attempts, failed_at is not null, last_error from bot_events where kind = 'challenge.accepted'")
            .fetch_one(&s.db)
            .await
            .unwrap();
    assert_eq!((attempts, failed), (MAX_ATTEMPTS, true));
    assert!(error.contains("salons de la pré-saison impossibles à créer") && error.contains("Unknown Guild"), "{error}");
    assert!(fake.0.lock().unwrap().threads.is_empty());
    propose_slot(&s.db, m, caps[0], at("2027-01-20T20:00:00Z"), at(NOW), Origin::Site).await.unwrap();
}

/// Défi annulé puis relancé : silence de 24 h seulement si un message est réellement parti.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn silence_apres_annulation_seulement_si_un_message_est_parti(db: sqlx::PgPool) {
    let W { s, fake, env, teams, caps } = world(db).await;
    let mut handlers = Registry::new();
    register(&mut handlers, Arc::new(env), Arc::new(fake.clone()));
    let (_stop, rx) = tokio::sync::watch::channel(false);
    let bot = || async {
        process_batch(&s.db, &handlers, &rx).await.unwrap();
        fake.0.lock().unwrap().dms.len()
    };
    let challenge = |now: &str| {
        let (db, now) = (s.db.clone(), at(now));
        async move { create_challenge(&db, teams[0], teams[1], caps[0], now).await.unwrap() }
    };
    let cancel = |c: Uuid| {
        let db = s.db.clone();
        async move { cancel_challenge(&db, c, caps[0], at(NOW)).await.unwrap() }
    };
    // Annulé avant le passage du bot : événement ignoré, le suivant prévient.
    cancel(challenge("2027-01-05T12:00:00Z").await).await;
    assert_eq!(bot().await, 0);
    // Messages privés fermés : rien n'est parti non plus.
    fake.0.lock().unwrap().dms_closed = true;
    let c = challenge("2027-01-05T12:01:00Z").await;
    assert_eq!(bot().await, 0);
    cancel(c).await;
    fake.0.lock().unwrap().dms_closed = false;
    let c = challenge("2027-01-05T12:02:00Z").await;
    assert_eq!(bot().await, 1);
    // Message parti : silence pendant 24 h, même en relançant plusieurs fois.
    cancel(c).await;
    for now in ["2027-01-05T12:03:00Z", "2027-01-06T12:01:59Z"] {
        let c = challenge(now).await;
        assert_eq!(bot().await, 1, "{now}");
        cancel(c).await;
    }
    // 24 h après le défi qui a prévenu : les défis silencieux ne prolongent rien.
    let c = challenge("2027-01-06T12:02:00Z").await;
    assert_eq!(bot().await, 2);
    // Une revanche après un match accepté n'est pas une relance.
    accept_challenge(&s.db, c, caps[1], at("2027-01-06T12:03:00Z")).await.unwrap();
    challenge("2027-01-06T12:04:00Z").await;
    assert_eq!(bot().await, 3);
}

/// Cinq équipes (Pieuvres, Calamars, E2, E3, E4), seeding [2, 3], cartes définies, brouillon de la semaine 1 généré.
async fn drafted(db: sqlx::PgPool) -> (W, Uuid, Vec<Uuid>) {
    let w = world(db).await;
    let season: Uuid = sqlx::query_scalar("select id from seasons").fetch_one(&w.s.db).await.unwrap();
    let mut teams = w.teams.to_vec();
    for i in 2..5 {
        teams.push(w.s.team_with_players(season, &format!("E{i}"), None, 4).await.0);
    }
    save_first_seeding(&w.s.db, season, &teams, &[2, 3], None).await.unwrap();
    w.s.preseason_maps().await;
    generate_week_draft(&w.s.db, season, 1, at(NOW)).await.unwrap();
    (w, season, teams)
}

impl W {
    async fn week_start(&self, now: &str) -> usize {
        announce_due(&self.s.db, &self.fake, &self.fake, "https://ligue.test", at(now)).await.unwrap()
    }
    /// Un tour de la file d'événements.
    async fn events(&self) {
        let env = Env { db: self.s.db.clone(), discord: self.fake.clone(), site_url: "https://ligue.test".into() };
        let mut handlers = Registry::new();
        splat_bot::preseason::register(&mut handlers, Arc::new(env));
        let (_stop, rx) = tokio::sync::watch::channel(false);
        process_batch(&self.s.db, &handlers, &rx).await.unwrap();
    }
    /// (match, équipe A, équipe B, fil) des matchs proposés.
    async fn proposed(&self) -> Vec<(Uuid, Uuid, Uuid, Option<String>)> {
        sqlx::query_as(
            "select id, team_a_id, team_b_id, discord_thread_id from matches where preseason_origin = 'proposed' order by id",
        )
        .fetch_all(&self.s.db)
        .await
        .unwrap()
    }
    async fn players(&self, teams: &[Uuid]) -> HashSet<String> {
        let ids: Vec<String> = sqlx::query_scalar(
            "select u.discord_id from roster_entries r join users u on u.id = r.user_id where r.season_team_id = any($1)",
        )
        .bind(teams)
        .fetch_all(&self.s.db)
        .await
        .unwrap();
        ids.into_iter().collect()
    }
    fn inside(&self, thread: &str) -> HashSet<String> {
        self.fake.0.lock().unwrap().inside.iter().filter(|(t, _)| t == thread).map(|(_, u)| u.clone()).collect()
    }
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn semaine_publiee_fils_et_annonce_une_seule_fois(db: sqlx::PgPool) {
    let (w, season, _) = drafted(db).await;
    // Match libre de la même semaine, sans fil : `challenge.accepted` s'en charge, pas `week-start`.
    accept_challenge(&w.s.db, w.challenge().await, w.caps[1], at(NOW)).await.unwrap();
    // Brouillon : tous les appels Discord possibles, aucun ne part (`swap_teams` compris).
    let d = w.proposed().await;
    let _ = swap_teams(&w.s.db, season, 1, d[0].1, d[1].1, at(NOW)).await;
    assert_eq!(w.week_start(NOW).await, 0, "brouillon : rien");
    w.events().await;
    send_nudges(&w.s.db, &w.fake, at("2027-01-08T12:00:00Z")).await.unwrap();
    send_reminders(&w.s.db, &w.fake, at(NOW)).await.unwrap();
    sync_members(&w.s.db, &w.fake, at(NOW)).await.unwrap();
    {
        let log = w.fake.0.lock().unwrap();
        assert!(log.channels.is_empty() && log.threads.is_empty() && log.posts.is_empty());
        assert!(log.members.is_empty() && log.dms.is_empty() && log.edits.is_empty());
    }

    publish_week(&w.s.db, season, 1, at(NOW)).await.unwrap();
    assert_eq!(w.week_start(NOW).await, 1);
    let matches = w.proposed().await;
    {
        let log = w.fake.0.lock().unwrap();
        assert_eq!(log.channels, ["S1 — Pré-saison", "résultats", "matchs-de-la-semaine", "discussion"]);
        assert_eq!(log.threads.len(), 2, "{:?}", log.threads);
        assert!(log.threads.iter().all(|(c, n)| c == "703" && n.ends_with("— pré-saison S1")), "{:?}", log.threads);
        assert_eq!(log.posts.len(), 3, "deux premiers messages, une annonce");
        let (_, first, buttons) = &log.posts[0];
        assert!(first.starts_with("**Pré-saison, semaine 1**, du lundi 4 janvier au dimanche 10 janvier."), "{first}");
        assert!(first.contains("1. Défense de zone") && *buttons == 1, "cartes, un seul bouton (pas de report) : {first}");
        let (channel, text, _) = &log.posts[2];
        assert_eq!(channel, "703");
        assert_eq!((text.matches("à planifier").count(), text.matches("Au repos").count()), (2, 1), "{text}");
        for (_, text, _) in &log.posts {
            let text = text.to_lowercase();
            for secret in ["confirmer", "limite", "intention", "écart", "seeding", "elo", "division"] {
                assert!(!text.contains(secret), "« {secret} » dans {text}");
            }
        }
    }
    for (_, a, b, thread) in &matches {
        assert_eq!(w.inside(thread.as_deref().unwrap()), w.players(&[*a, *b]).await);
    }
    assert_eq!(w.week_start("2027-01-06T12:01:00Z").await, 0, "rejeu");
    assert_eq!(w.fake.0.lock().unwrap().threads.len(), 2);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn adversaires_echanges_apres_l_annonce(db: sqlx::PgPool) {
    let (w, season, _) = drafted(db).await;
    // Publiée en avance : annoncée sans attendre le lundi.
    publish_week(&w.s.db, season, 1, at("2027-01-02T12:00:00Z")).await.unwrap();
    assert_eq!(w.week_start("2027-01-02T12:00:00Z").await, 1);
    let before = w.proposed().await;
    // Un joueur parti depuis était encore dans le fil.
    sqlx::query("update roster_entries set left_at = now() where season_team_id = $1 and not is_captain and user_id = (select user_id from roster_entries where season_team_id = $1 and not is_captain limit 1)")
        .bind(before[0].1).execute(&w.s.db).await.unwrap();
    // Un référent qui joue aussi garde l'accès : staff.
    let referent: Uuid = sqlx::query_scalar(
        "insert into division_staff (organization_id, division_id, user_id)
         select m.organization_id, m.division_id, r.user_id from matches m join roster_entries r on r.season_team_id = m.team_b_id
         where m.id = $1 limit 1 returning user_id",
    )
    .bind(before[0].0)
    .fetch_one(&w.s.db)
    .await
    .unwrap();
    let referent: String =
        sqlx::query_scalar("select discord_id from users where id = $1").bind(referent).fetch_one(&w.s.db).await.unwrap();
    let origin = w.fake.0.lock().unwrap().posts.last().unwrap().1.clone();
    swap_teams(&w.s.db, season, 1, before[0].2, before[1].2, at(NOW)).await.unwrap();

    let posts = w.fake.0.lock().unwrap().posts.len();
    w.events().await;
    w.events().await;
    let left: HashSet<String> = before.iter().flat_map(|m| w.inside(m.3.as_deref().unwrap())).collect();
    assert_eq!(left, HashSet::from([referent.clone()]), "anciens fils vidés, joueur parti compris");
    {
        let log = w.fake.0.lock().unwrap();
        assert_eq!(log.posts.len(), posts + 2, "un avis par ancien fil");
        assert!(log.posts[posts].1.contains("ce match n'aura pas lieu"));
        // L'annonce d'origine ne mène plus aux anciens fils.
        let (channel, id, text) = log.edits.last().unwrap();
        assert_eq!((channel.as_str(), id.as_str()), ("703", "503"));
        assert!(origin.contains("<#901>") && !text.contains("<#") && text.contains("adversaires ont changé"), "{text}");
        assert!(text.contains("Au repos"), "la ligne du repos reste : {text}");
    }

    assert_eq!(w.week_start(NOW).await, 1);
    let after = w.proposed().await;
    for (id, a, b, thread) in &after {
        assert!(before.iter().all(|x| x.0 != *id && x.3 != *thread), "nouveau match, nouveau fil");
        assert!(
            w.inside(thread.as_deref().unwrap()).is_subset(&(&w.players(&[*a, *b]).await | &HashSet::from([referent.clone()])))
        );
    }
    {
        let log = w.fake.0.lock().unwrap();
        let text = &log.posts.last().unwrap().1;
        assert!(text.starts_with("**Pré-saison, semaine 1 : changement d'adversaires**"), "{text}");
        assert_eq!(text.matches("à planifier").count(), 2, "{text}");
        assert!(!text.contains("Au repos"), "seulement dans la première annonce : {text}");
    }
    assert_eq!(w.week_start(NOW).await, 0);

    // Échange avec l'équipe au repos : le message qui la cite est corrigé aussi.
    let rest: Uuid = sqlx::query_scalar("select season_team_id from preseason_byes").fetch_one(&w.s.db).await.unwrap();
    swap_teams(&w.s.db, season, 1, after[0].1, rest, at(NOW)).await.unwrap();
    let name: String = sqlx::query_scalar("select t.name from season_teams s join teams t on t.id = s.team_id where s.id = $1")
        .bind(after[0].1)
        .fetch_one(&w.s.db)
        .await
        .unwrap();
    w.events().await;
    let log = w.fake.0.lock().unwrap();
    let last = log.edits.iter().rfind(|e| e.1 == "503").unwrap();
    assert!(last.2.contains(&format!("Au repos : **{name}**")), "{}", last.2);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn nouvelle_duree_annoncee_dans_le_fil_des_matchs_libres(db: sqlx::PgPool) {
    let w = world(db).await;
    accept_challenge(&w.s.db, w.challenge().await, w.caps[1], at(NOW)).await.unwrap();
    handle_accepted(&w.env, &w.fake, &w.event("challenge.accepted").await).await.unwrap();
    let season: Uuid = sqlx::query_scalar("select id from seasons").fetch_one(&w.s.db).await.unwrap();
    let config = PreseasonConfig { rounds: 4, first_monday: "2027-01-04".into(), min_matches: None };
    set_preseason_config(&w.s.db, season, Some(&config), false, at(NOW)).await.unwrap();
    let posts = w.fake.0.lock().unwrap().posts.len();
    w.events().await;
    w.events().await;
    let log = w.fake.0.lock().unwrap();
    assert_eq!(log.posts.len(), posts + 1);
    let (thread, text, _) = log.posts.last().unwrap();
    assert!(thread == "901" && text.contains("au plus tard le dimanche 31 janvier"), "{text}");
}

/// Le staff, puis le capitaine en privé, sans un mot du seeding ni de l'Elo.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn minimum_hors_d_atteinte_annonce_au_staff_et_au_capitaine(db: sqlx::PgPool) {
    let w = world(db).await;
    sqlx::query("update organizations set staff_channel_id = '900', staff_role_id = '800'").execute(&w.s.db).await.unwrap();
    // Semaines 1 et 2 passées sans match : il n'en reste qu'une pour un minimum de 2.
    assert_eq!(warn_unreachable_minimum(&w.s.db, at("2027-01-18T12:00:00Z")).await.unwrap(), 2);
    w.events().await;
    w.events().await;
    {
        let log = w.fake.0.lock().unwrap();
        assert_eq!((log.posts.len(), log.dms.len()), (2, 2), "une fois par équipe");
        let (channel, staff, _) = log.posts.iter().find(|p| p.1.contains("Pieuvres")).unwrap();
        assert!(channel == "900" && staff.contains("minimum de 2 match(s)") && staff.contains("éligibilité"), "{staff}");
        let (_, text) = log.dms.iter().find(|d| d.0 == "100").unwrap();
        assert!(text.contains(&format!("/mon-equipe/inscription/{}#matchs-libres", w.teams[0])), "{text}");
        for secret in ["seeding", "elo", "brouillon", "division", "éligibilité"] {
            assert!(!text.to_lowercase().contains(secret), "{secret} : {text}");
        }
    }
    // Signalée une fois la pré-saison finie : plus de match libre à proposer.
    sqlx::query("update season_teams set preseason_min_warned_at = null").execute(&w.s.db).await.unwrap();
    warn_unreachable_minimum(&w.s.db, at("2027-01-25T12:00:00Z")).await.unwrap();
    w.events().await;
    let log = w.fake.0.lock().unwrap();
    assert!(
        log.dms.len() == 4
            && log.dms[2..].iter().all(|d| d.1.contains("terminée") && !d.1.contains("match libre") && !d.1.contains("comptés"))
    );
}

/// 18 matchs aux noms longs, panne au deuxième message : la reprise ne répète ni le premier ni aucun match.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn longue_annonce_reprise_apres_une_panne(db: sqlx::PgPool) {
    let (w, season, _) = drafted(db).await;
    sqlx::query("update teams set name = rpad(left(name, 3), 32, '*')").execute(&w.s.db).await.unwrap();
    sqlx::query("insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id, kind, preseason_origin, preseason_intent) select organization_id, division_id, week_id, week_id, team_a_id, team_b_id, kind, preseason_origin, preseason_intent from matches, generate_series(1, 8)")
        .execute(&w.s.db).await.unwrap();
    publish_week(&w.s.db, season, 1, at(NOW)).await.unwrap();
    // 18 premiers messages, puis une seule annonce passe.
    w.fake.0.lock().unwrap().fail_after = Some(19);
    assert!(announce_due(&w.s.db, &w.fake, &w.fake, "", at(NOW)).await.is_err());
    assert_eq!(w.week_start(NOW).await, 1);
    assert_eq!(w.week_start(NOW).await, 0);
    let log = w.fake.0.lock().unwrap();
    let posts: Vec<&String> = log.posts.iter().filter(|p| p.0 == "703").map(|p| &p.1).collect();
    assert!(posts.len() > 1 && posts.iter().all(|t| t.chars().count() < 2000), "{}", posts.len());
    assert!(posts.iter().all(|t| !t.contains("changement")), "reprise, pas un échange");
    assert_eq!(log.threads.len(), 18);
    for thread in 901..919 {
        assert_eq!(posts.iter().filter(|t| t.contains(&format!("<#{thread}>"))).count(), 1, "{thread}");
    }
    assert_eq!(posts.iter().filter(|t| t.contains("Au repos")).count(), 1);
}
