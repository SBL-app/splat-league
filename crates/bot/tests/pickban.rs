use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use jiff::{SignedDuration, Timestamp};
use splat_bot::announcements::Env;
use splat_bot::events::{Registry, process_batch};
use splat_bot::interactions::{Action, Input, Reply, SELECTED, handle};
use splat_bot::match_thread::first_message_buttons;
use splat_bot::messages::{Message, Messenger, ThreadMessenger, UnknownMessage};
use splat_bot::pickban::{DUPLICATE, STALE, apply_timeouts, help, refresh_progress};
use splat_core::Mode;
use splat_core::pickban::Phase;
use splat_db::MatchStatus;
use splat_db::pickban::pickban_state;
use splat_db::week_config::{WeekConfig, WeekPool, set_week_config};
use sqlx::PgPool;
use tokio::sync::watch;
use uuid::Uuid;

/// Message posté ou modifié : message, contenu, boutons, menu (`custom_id` et valeurs).
#[derive(Debug, Clone, PartialEq)]
struct Sent {
    id: String,
    content: String,
    buttons: Vec<String>,
    select: Option<(String, Vec<String>)>,
}

#[derive(Default)]
struct Log {
    posts: Vec<Sent>,
    edits: Vec<Sent>,
    /// `edit_message` : message supprimé (« Unknown Message »), ou panne passagère.
    gone: bool,
    flaky: bool,
}

/// Messages numérotés 1000, 1001…
#[derive(Clone, Default)]
struct Fake(Arc<Mutex<Log>>);

fn sent(id: &str, msg: &Message) -> Sent {
    Sent {
        id: id.into(),
        content: msg.content.clone(),
        buttons: msg.buttons.iter().map(|b| b.custom_id.clone()).collect(),
        select: msg.select.as_ref().map(|s| (s.custom_id.clone(), s.options.iter().map(|o| o.0.clone()).collect())),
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
    async fn post_message(&self, _: &str, msg: &Message) -> anyhow::Result<String> {
        let mut log = self.0.lock().unwrap();
        let id = (1000 + log.posts.len()).to_string();
        log.posts.push(sent(&id, msg));
        Ok(id)
    }
    async fn edit_message(&self, _: &str, message_id: &str, msg: &Message) -> anyhow::Result<()> {
        let mut log = self.0.lock().unwrap();
        if log.gone {
            return Err(UnknownMessage.into());
        }
        anyhow::ensure!(!log.flaky, "Discord en panne");
        log.edits.push(sent(message_id, msg));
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
    fn set(&self, gone: bool, flaky: bool) {
        let mut log = self.0.lock().unwrap();
        (log.gone, log.flaky) = (gone, flaky);
    }
    /// Dernier état du message de déroulé (1000 : le premier posté).
    fn progress(&self) -> Sent {
        let log = self.0.lock().unwrap();
        log.edits.iter().rev().find(|e| e.id == "1000").cloned().unwrap_or_else(|| log.posts[0].clone())
    }
}

const NOW: &str = "2027-01-06T20:00:00Z";
const FIRST: &str = "500";
const POOL: [&str; 4] = ["urchin-underpass", "hammerhead-bridge", "eeltail-alley", "undertow-spillway"];

fn now() -> Timestamp {
    NOW.parse().unwrap()
}

fn mins(n: i64) -> Timestamp {
    now() + SignedDuration::from_mins(n)
}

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

/// Semaine 1 en pick/ban (Défense de zone sur 4 cartes, 1 ban par tour, manche 0 sur Canyon aux colonnes), délai 120 s,
/// match fixé « Les Pieuvres » (capitaine 11, membre 12) – « Les Calamars » (capitaine 21), fil 900, premier message 500.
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
    let config = WeekConfig::Pickban {
        game0_stage: "scorch-gorge".into(),
        bans_per_turn: 1,
        games: (1..=7).map(|n| (n, Mode::SZ)).collect(),
        pools: vec![WeekPool { mode: Mode::SZ, stages: Some(POOL.iter().map(|s| s.to_string()).collect()) }],
    };
    set_week_config(&db, week, &config).await.unwrap();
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
    let m: Uuid = sqlx::query_scalar("insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id, discord_thread_id, discord_first_message_id, status, scheduled_at) values ($1, $2, $3, $3, $4, $5, '900', $6, 'scheduled', '2027-01-06T20:00:00Z') returning id")
        .bind(org).bind(division).bind(week).bind(teams[0]).bind(teams[1]).bind(FIRST).fetch_one(&db).await.unwrap();
    W { db, m, gw: Fake::default() }
}

impl W {
    async fn click_at(&self, who: &str, action: Action, stage: Option<&str>, at: Timestamp) -> Reply {
        let fields: HashMap<String, String> = stage.map(|s| (SELECTED.to_string(), s.to_string())).into_iter().collect();
        let input = Input { action, discord_id: who.into(), discord_username: who.into(), fields, now: at };
        handle(&self.db, &self.gw, &input).await.unwrap()
    }

    async fn click(&self, who: &str, action: Action) -> Reply {
        self.click_at(who, action, None, now()).await
    }

    async fn phase(&self) -> Phase {
        pickban_state(&self.db, self.m).await.unwrap().0.phase
    }

    async fn message_id(&self) -> Option<String> {
        sqlx::query_scalar("select discord_pickban_message_id from matches where id = $1")
            .bind(self.m)
            .fetch_one(&self.db)
            .await
            .unwrap()
    }

    async fn status(&self) -> String {
        sqlx::query_scalar("select status::text from matches where id = $1").bind(self.m).fetch_one(&self.db).await.unwrap()
    }

    /// Étapes enregistrées : manches, puis bans et picks.
    async fn counts(&self) -> (i64, i64) {
        sqlx::query_as(
            "select (select count(*) from games where match_id = $1), (select count(*) from pickban_actions where match_id = $1)",
        )
        .bind(self.m)
        .fetch_one(&self.db)
        .await
        .unwrap()
    }

    fn win(&self, suite: &str) -> Action {
        Action::PickbanWin(self.m, suite.into())
    }

    fn stage(&self, game: i32) -> Action {
        Action::PickbanStage(self.m, game.to_string())
    }

    async fn process_events(&self) -> usize {
        let mut handlers = Registry::new();
        let env = Env { db: self.db.clone(), discord: self.gw.clone(), site_url: String::new() };
        splat_bot::scores::register(&mut handlers, Arc::new(env));
        let (_tx, stop) = watch::channel(false);
        process_batch(&self.db, &handlers, &stop).await.unwrap()
    }

    /// Lancé par 11 (aide déjà vue par 11 et 21) ; manche 0 gagnée par les Pieuvres : elles bannissent pour la manche 1.
    async fn started(&self) {
        sqlx::query("update users set pickban_help_shown_at = now()").execute(&self.db).await.unwrap();
        assert_eq!(self.click("11", Action::PickbanStart(self.m)).await, Reply::Done);
        assert_eq!(self.click("21", self.win("0A")).await, Reply::Done);
    }
}

fn ephemeral(r: Reply) -> String {
    match r {
        Reply::Ephemeral(text) => text,
        other => panic!("réponse éphémère attendue : {other:?}"),
    }
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn deroule_complet_jusqu_a_la_validation(db: PgPool) {
    let w = world(db).await;
    let buttons = first_message_buttons(w.m, MatchStatus::Scheduled, false, false);
    assert_eq!(buttons.iter().map(|b| b.custom_id.clone()).collect::<Vec<_>>(), [Action::PickbanStart(w.m).custom_id()]);
    assert!(first_message_buttons(w.m, MatchStatus::InProgress, false, true).is_empty());

    // Un membre non capitaine ne lance rien et ne reçoit pas l'aide.
    assert_eq!(ephemeral(w.click("12", Action::PickbanStart(w.m)).await), "Pas capitaine de l'équipe.");
    // Premier clic d'un capitaine : l'aide, en éphémère.
    assert_eq!(ephemeral(w.click("11", Action::PickbanStart(w.m)).await), help(120));
    assert_eq!(w.status().await, "in_progress");
    let posts = w.gw.posts();
    assert_eq!(posts.len(), 1);
    assert!(posts[0].content.starts_with("**Pick/ban** — **Les Pieuvres** 0 – 0 **Les Calamars**"), "{}", posts[0].content);
    assert!(posts[0].content.contains("Manche 0 — Guerre de territoire, Canyon aux colonnes : qui a gagné ?"));
    assert_eq!(posts[0].buttons, [w.win("0A").custom_id(), w.win("0B").custom_id()]);
    // « Lancer le match » quitte le premier message.
    assert!(w.gw.edits().iter().any(|e| e.id == FIRST && e.buttons.is_empty()));
    // Second lancement : refus, accompagné de l'aide pour ce capitaine qui ne l'a pas encore vue.
    let again = ephemeral(w.click("21", Action::PickbanStart(w.m)).await);
    assert!(again.starts_with("Transition de statut interdite : seul un match planifié") && again.ends_with(&help(120)));

    let mut winners = ["0A", "1A", "2B", "3A", "4A", "5A"].into_iter();
    let mut played = vec![];
    let mut minute = 1;
    loop {
        let progress = w.gw.progress();
        match w.phase().await {
            Phase::AwaitingResult { stage, .. } => {
                played.push(stage);
                let suite = winners.next().unwrap();
                assert!(progress.buttons.contains(&w.win(suite).custom_id()), "{progress:?}");
                // Le dernier résultat vient des Pieuvres : leur adversaire valide.
                let who = if suite == "5A" { "11" } else { "21" };
                let r = w.click_at(who, w.win(suite), None, mins(minute)).await;
                assert_eq!(r, Reply::Done);
            }
            Phase::Ban { game, by, .. } | Phase::Pick { game, by } => {
                let (custom_id, options) = progress.select.clone().expect("menu des cartes");
                assert_eq!(custom_id, w.stage(game).custom_id());
                // Carte déjà jouée : absente du menu (tant que la liste n'est pas épuisée, SPEC §9.4 et `available_stages`).
                if !POOL.iter().all(|s| played.iter().any(|p| p == s)) {
                    assert!(options.iter().all(|s| !played.contains(s)), "{options:?} / {played:?}");
                }
                assert!(progress.content.contains("Fin du délai <t:"), "{}", progress.content);
                let (right, wrong) = if by == splat_core::Side::A { ("11", "21") } else { ("21", "11") };
                let refused = ephemeral(w.click_at(wrong, w.stage(game), Some(&options[0]), mins(minute)).await);
                assert_eq!(refused, "Pick/ban : ce n'est pas à ce camp d'agir.");
                assert_eq!(w.click_at(right, w.stage(game), Some(&options[0]), mins(minute)).await, Reply::Done);
            }
            Phase::Done { winner } => {
                assert_eq!(winner, splat_core::Side::A);
                break;
            }
        }
        minute += 1;
    }
    let progress = w.gw.progress();
    assert!(progress.content.contains("Pick/ban terminé : **Les Pieuvres** gagne."), "{}", progress.content);
    assert!(progress.content.contains("**Les Pieuvres** 4 – 1 **Les Calamars**"), "{}", progress.content);
    assert!(progress.buttons.is_empty() && progress.select.is_none());
    assert_eq!(w.status().await, "awaiting_validation");
    // Un seul message de déroulé, édité à chaque étape.
    assert_eq!(w.gw.posts().len(), 1);

    // Validation par les boutons de #88.
    assert_eq!(w.process_events().await, 1);
    let posts = w.gw.posts();
    assert!(posts[1].content.starts_with("Score proposé :\n**Les Pieuvres** 4 – 1 **Les Calamars**"), "{}", posts[1].content);
    assert_eq!(posts[1].buttons, [Action::ConfirmScore(w.m).custom_id(), Action::ContestScore(w.m).custom_id()]);
    assert!(matches!(w.click("21", Action::ConfirmScore(w.m)).await, Reply::Update(_)));
    assert_eq!(w.status().await, "validated");
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn custom_id_forges_refuses(db: PgPool) {
    let w = world(db).await;
    w.started().await;
    assert!(matches!(w.phase().await, Phase::Ban { game: 1, .. }));
    // Hors des équipes, membre non capitaine : rien.
    for who in ["99", "12"] {
        assert_eq!(ephemeral(w.click_at(who, w.stage(1), Some(POOL[0]), now()).await), "Pas capitaine de l'équipe.");
        assert_eq!(ephemeral(w.click(who, w.win("1A")).await), "Pas capitaine de l'équipe.");
    }
    // Mauvaise manche, résultat hors phase, carte hors liste.
    assert_eq!(ephemeral(w.click_at("11", w.stage(2), Some(POOL[0]), now()).await), STALE);
    assert_eq!(ephemeral(w.click("11", w.win("1A")).await), STALE);
    assert_eq!(ephemeral(w.click_at("11", w.stage(1), Some("makomart"), now()).await), "Pick/ban : carte indisponible.");
    assert_eq!(ephemeral(w.click_at("11", w.stage(1), None, now()).await), STALE);
    assert_eq!(w.counts().await.1, 0);
    assert!(matches!(w.phase().await, Phase::Ban { game: 1, .. }));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn deux_clics_vainqueur_simultanes_une_seule_etape(db: PgPool) {
    let w = world(db).await;
    sqlx::query("update users set pickban_help_shown_at = now()").execute(&w.db).await.unwrap();
    assert_eq!(w.click("11", Action::PickbanStart(w.m)).await, Reply::Done);
    let (a, b) = tokio::join!(w.click("11", w.win("0A")), w.click("21", w.win("0A")));
    let mut replies = [a, b];
    replies.sort_by_key(|r| matches!(r, Reply::Ephemeral(_)));
    assert_eq!(replies[0], Reply::Done);
    let refused = ephemeral(replies[1].clone());
    assert!(refused == STALE || refused == "Pick/ban : action hors phase.", "{refused}");
    assert_eq!(w.counts().await, (1, 0));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn delai_depasse_puis_reprise_apres_redemarrage(db: PgPool) {
    let w = world(db).await;
    w.started().await;
    w.gw.edits();
    // Avant l'échéance : rien.
    assert!(apply_timeouts(&w.db, &w.gw, mins(1)).await.unwrap().is_empty());
    assert!(w.gw.edits().is_empty());

    // Redémarrage : ban commencé il y a 3 min, délai 2 min → appliqué au premier tour (pas de ban), déroulé réécrit.
    assert_eq!(apply_timeouts(&w.db, &w.gw, mins(3)).await.unwrap(), [w.m]);
    assert_eq!(w.phase().await, Phase::Pick { game: 1, by: splat_core::Side::B });
    let edits = w.gw.edits();
    assert_eq!(edits.len(), 1);
    assert!(edits[0].content.contains("**Les Calamars** choisit la carte."), "{}", edits[0].content);
    let deadline = (mins(3) + SignedDuration::from_mins(2)).as_second();
    assert!(edits[0].content.contains(&format!("Fin du délai <t:{deadline}:R>.")), "{}", edits[0].content);
    // Rejeu du même tour : rien de plus.
    assert!(apply_timeouts(&w.db, &w.gw, mins(3)).await.unwrap().is_empty());
    assert!(w.gw.edits().is_empty());
    let timed_out: i64 = sqlx::query_scalar("select count(*) from pickban_actions where match_id = $1 and timed_out")
        .bind(w.m)
        .fetch_one(&w.db)
        .await
        .unwrap();
    assert_eq!(timed_out, 1);

    // Pick expiré : carte tirée dans la liste.
    assert_eq!(apply_timeouts(&w.db, &w.gw, mins(5)).await.unwrap(), [w.m]);
    let Phase::AwaitingResult { game: 1, stage } = w.phase().await else { panic!("résultat de la manche 1 attendu") };
    assert!(POOL.contains(&stage.as_str()));
    w.gw.edits();

    // Panne passagère à la modification : le message est gardé, rien n'est reposté.
    w.gw.set(false, true);
    assert!(refresh_progress(&w.db, &w.gw, w.m).await.is_err());
    assert_eq!(w.message_id().await.as_deref(), Some("1000"));
    assert!(apply_timeouts(&w.db, &w.gw, mins(6)).await.unwrap().is_empty());
    assert_eq!(w.gw.posts().len(), 1);
    // Message supprimé à la main (« Unknown Message ») : à reposter, reposté au tour suivant, une seule fois.
    w.gw.set(true, false);
    assert!(refresh_progress(&w.db, &w.gw, w.m).await.is_err());
    assert_eq!(w.message_id().await.as_deref(), Some(""));
    w.gw.set(false, false);
    assert!(apply_timeouts(&w.db, &w.gw, mins(6)).await.unwrap().is_empty());
    assert!(apply_timeouts(&w.db, &w.gw, mins(6)).await.unwrap().is_empty());
    let posts = w.gw.posts();
    assert_eq!(posts.len(), 2);
    assert_eq!(posts[1].buttons, [w.win("1A").custom_id(), w.win("1B").custom_id()]);
    assert_eq!(w.message_id().await.as_deref(), Some("1001"));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn deux_posts_concurrents_un_seul_deroule_retenu(db: PgPool) {
    let w = world(db).await;
    w.started().await;
    for _ in 0..5 {
        // Message à poster (supprimé, ou lancement en cours) : le clic et la boucle le postent en même temps.
        sqlx::query("update matches set discord_pickban_message_id = ''").execute(&w.db).await.unwrap();
        let before = w.gw.posts().len();
        w.gw.edits();
        let (a, b) = tokio::join!(refresh_progress(&w.db, &w.gw, w.m), refresh_progress(&w.db, &w.gw, w.m));
        a.unwrap();
        b.unwrap();
        let new: Vec<Sent> = w.gw.posts()[before..].to_vec();
        let emptied: Vec<String> =
            w.gw.edits().into_iter().filter(|e| e.content == DUPLICATE && e.buttons.is_empty()).map(|e| e.id).collect();
        // Un seul message vivant : celui qui est retenu ; tout autre posté a été vidé.
        let kept = w.message_id().await.unwrap();
        assert!(new.iter().any(|p| p.id == kept));
        assert_eq!(new.iter().filter(|p| !emptied.contains(&p.id)).map(|p| p.id.clone()).collect::<Vec<_>>(), [kept]);
    }
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn match_en_cours_sans_lancement_par_le_bot_pas_de_deroule(db: PgPool) {
    let w = world(db).await;
    // Import SplatNet : match en cours sans lancement par le bot.
    sqlx::query("update matches set status = 'in_progress'").execute(&w.db).await.unwrap();
    assert!(apply_timeouts(&w.db, &w.gw, mins(10)).await.unwrap().is_empty());
    assert!(w.gw.posts().is_empty());
    assert_eq!(w.message_id().await, None);
}
