//! Port de `apps/worker/src/cycle.test.ts` : base réelle, client SplatNet factice.

use std::cell::RefCell;
use std::collections::HashMap;

use jiff::{SignedDuration, Timestamp};
use splat_core::import::{ImportedBattle, ImportedPlayer};
use splat_core::{Mode, Side};
use splat_db::crypto::encrypt_token;
use splat_db::import::{FetchedBattle, ImportOutcome, select_battles_by_staff};
use splat_worker::{CycleOutcome, FetchError, SplatNetClient, run_import_cycle};
use sqlx::PgPool;
use uuid::Uuid;

use CycleOutcome::{Import, NoLinkedPlayer};
use ImportOutcome::{Decided, Pending};
use splat_core::import::ImportDecision::*;

const KEY: [u8; 32] = [7; 32];
const STAGES: [&str; 7] = ["s1", "s2", "s3", "s4", "s5", "s6", "s7"];

fn min(m: i64) -> Timestamp {
    "2027-01-06T20:00:00Z".parse::<Timestamp>().unwrap() + SignedDuration::from_mins(m)
}

struct Seeded {
    match_id: Uuid,
    org: Uuid,
    users: HashMap<String, Uuid>,
    staff: Uuid,
}

/// Match Alpha (A) vs Beta (B) prévu à T, manches 1..7 en zones sur s1..s7 ; a1 et b1 liés.
async fn seed(db: &PgPool) -> Seeded {
    let q = |sql: &'static str| sqlx::query_scalar::<_, Uuid>(sql);
    let org = q("insert into organizations (discord_guild_id, name) values ('g', 'g') returning id").fetch_one(db).await.unwrap();
    let league =
        q("insert into leagues (organization_id, name) values ($1, 'L') returning id").bind(org).fetch_one(db).await.unwrap();
    let season = q("insert into seasons (organization_id, league_id, name, first_monday, status)
                    values ($1, $2, 'S1', '2027-01-04', 'running') returning id")
    .bind(org)
    .bind(league)
    .fetch_one(db)
    .await
    .unwrap();
    let div = q("insert into divisions (organization_id, season_id, rank, name) values ($1, $2, 1, 'D1') returning id")
        .bind(org)
        .bind(season)
        .fetch_one(db)
        .await
        .unwrap();
    let week =
        q("insert into weeks (organization_id, division_id, index, starts_at, ends_at) values ($1, $2, 1, $3, $4) returning id")
            .bind(org)
            .bind(div)
            .bind(jiff_sqlx(min(-3000)))
            .bind(jiff_sqlx(min(3000)))
            .fetch_one(db)
            .await
            .unwrap();
    for (i, stage) in STAGES.iter().enumerate() {
        sqlx::query("insert into week_games (organization_id, week_id, number, mode, stage) values ($1, $2, $3, 'SZ', $4)")
            .bind(org)
            .bind(week)
            .bind(i as i32 + 1)
            .bind(stage)
            .execute(db)
            .await
            .unwrap();
    }

    let mut users = HashMap::new();
    let mut team_ids = Vec::new();
    for (name, prefix) in [("Alpha", "a"), ("Beta", "b")] {
        let t = q("insert into teams (organization_id, name) values ($1, $2) returning id")
            .bind(org)
            .bind(name)
            .fetch_one(db)
            .await
            .unwrap();
        let st =
            q("insert into season_teams (organization_id, season_id, team_id, division_id) values ($1, $2, $3, $4) returning id")
                .bind(org)
                .bind(season)
                .bind(t)
                .bind(div)
                .fetch_one(db)
                .await
                .unwrap();
        for i in 1..=4 {
            let id = format!("{prefix}{i}");
            let u = q("insert into users (discord_id, discord_username) values ($1, $1) returning id")
                .bind(&id)
                .fetch_one(db)
                .await
                .unwrap();
            sqlx::query("insert into in_game_names (user_id, name, valid_from) values ($1, $2, $3)")
                .bind(u)
                .bind(format!("{id}#0"))
                .bind(jiff_sqlx(min(-10_000)))
                .execute(db)
                .await
                .unwrap();
            sqlx::query(
                "insert into roster_entries (organization_id, season_id, season_team_id, user_id, joined_at) values ($1, $2, $3, $4, $5)",
            )
            .bind(org)
            .bind(season)
            .bind(st)
            .bind(u)
            .bind(jiff_sqlx(min(-10_000)))
            .execute(db)
            .await
            .unwrap();
            users.insert(id, u);
        }
        team_ids.push(st);
    }
    for u in ["a1", "b1"] {
        sqlx::query("insert into nintendo_links (user_id, session_token) values ($1, $2)")
            .bind(users[u])
            .bind(encrypt_token(&KEY, &format!("token-{u}")).unwrap())
            .execute(db)
            .await
            .unwrap();
    }
    let match_id = q("insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id, status, scheduled_at)
                      values ($1, $2, $3, $3, $4, $5, 'scheduled', $6) returning id")
    .bind(org)
    .bind(div)
    .bind(week)
    .bind(team_ids[0])
    .bind(team_ids[1])
    .bind(jiff_sqlx(min(0)))
    .fetch_one(db)
    .await
    .unwrap();
    let staff =
        q("insert into users (discord_id, discord_username) values ('staff', 'staff') returning id").fetch_one(db).await.unwrap();
    Seeded { match_id, org, users, staff }
}

fn jiff_sqlx(t: Timestamp) -> splat_db::Ts {
    splat_db::ts(t)
}

fn seen(ids: &[&str]) -> Vec<ImportedPlayer> {
    ids.iter().map(|id| ImportedPlayer { npln_id: format!("n-{id}"), name: format!("{id}#0") }).collect()
}

fn a4() -> Vec<ImportedPlayer> {
    seen(&["a1", "a2", "a3", "a4"])
}

/// Partie jouée à T + `m` minutes ; le vainqueur est donné par côté.
fn battle_with(m: i64, stage: &str, winner: Side, a: Vec<ImportedPlayer>) -> FetchedBattle {
    let id = format!("bt-{m}");
    let battle = ImportedBattle {
        id: id.clone(),
        played_at: min(m),
        mode: Mode::SZ,
        stage: stage.into(),
        teams: [a, seen(&["b1", "b2", "b3", "b4"])],
        winner: if winner == Side::A { 0 } else { 1 },
    };
    FetchedBattle { battle, raw: serde_json::json!({ "id": id }) }
}

fn battle(m: i64, stage: &str, winner: Side) -> FetchedBattle {
    battle_with(m, stage, winner, a4())
}

/// Client factice : renvoie l'historique courant, quel que soit le joueur lié ; trace les jetons utilisés.
#[derive(Default)]
struct Fake {
    history: RefCell<Vec<FetchedBattle>>,
    tokens: RefCell<Vec<String>>,
}

impl Fake {
    fn new(history: Vec<FetchedBattle>) -> Self {
        Fake { history: RefCell::new(history), tokens: RefCell::default() }
    }
}

impl SplatNetClient for Fake {
    async fn fetch_private_battles(&self, token: &str, _: Timestamp) -> Result<Vec<FetchedBattle>, FetchError> {
        self.tokens.borrow_mut().push(token.into());
        Ok(self.history.borrow().clone())
    }
}

/// Client factice par joueur lié : historique propre à chaque jeton.
struct PerToken(HashMap<&'static str, Vec<FetchedBattle>>);

impl SplatNetClient for PerToken {
    async fn fetch_private_battles(&self, token: &str, _: Timestamp) -> Result<Vec<FetchedBattle>, FetchError> {
        Ok(self.0.get(token).cloned().unwrap_or_default())
    }
}

/// Même partie vue par un autre joueur : id SplatNet différent, même horodatage, mode et carte.
fn seen_by(who: &str, f: &FetchedBattle) -> FetchedBattle {
    let mut f = f.clone();
    f.battle.id = format!("{who}-{}", f.battle.id);
    f
}

async fn status(db: &PgPool, id: Uuid) -> String {
    sqlx::query_scalar("select status::text from matches where id = $1").bind(id).fetch_one(db).await.unwrap()
}

async fn games(db: &PgPool, id: Uuid) -> Vec<(i32, String, String)> {
    sqlx::query_as("select number, stage, winner from games where match_id = $1 order by number")
        .bind(id)
        .fetch_all(db)
        .await
        .unwrap()
}

/// Événements du bot enfilés : `(kind, payload)`, dans l'ordre.
async fn events(db: &PgPool) -> Vec<(String, serde_json::Value)> {
    sqlx::query_as("select kind, payload from bot_events order by created_at, id").fetch_all(db).await.unwrap()
}

async fn cycle(db: &PgPool, client: &impl SplatNetClient, at: i64) -> Vec<(Uuid, CycleOutcome)> {
    run_import_cycle(db, client, &KEY, min(at)).await.unwrap()
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn fenetre_rien_avant_l_heure_ni_apres_2h30(db: PgPool) {
    let s = seed(&db).await;
    let fake = Fake::new(vec![battle(5, "s1", Side::A)]);
    cycle(&db, &fake, -1).await;
    cycle(&db, &fake, 151).await;
    assert!(fake.tokens.borrow().is_empty());
    assert_eq!(status(&db, s.match_id).await, "scheduled");
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn import_partiel_puis_complet(db: PgPool) {
    let s = seed(&db).await;
    assert_eq!(cycle(&db, &Fake::new(vec![]), 1).await, vec![(s.match_id, Import(Pending))]);
    assert_eq!(status(&db, s.match_id).await, "scheduled", "aucune manche : le match n'a pas commencé");
    let fake = Fake::new(vec![battle(5, "s1", Side::A), battle(12, "s9", Side::B), battle(20, "s2", Side::B)]);

    assert_eq!(cycle(&db, &fake, 25).await, vec![(s.match_id, Import(Pending))]);
    assert_eq!(fake.tokens.borrow().len(), 1);
    assert!(["token-a1", "token-b1"].contains(&fake.tokens.borrow()[0].as_str()));
    assert_eq!(status(&db, s.match_id).await, "in_progress");

    fake.history.borrow_mut().extend([
        battle(30, "s3", Side::A),
        battle(40, "s4", Side::A),
        battle(50, "s5", Side::A),
        battle(60, "s6", Side::A),
    ]);
    assert_eq!(cycle(&db, &fake, 65).await, vec![(s.match_id, Import(Decided(Validate)))]);
    assert_eq!(status(&db, s.match_id).await, "validated");
    let final_event = ("match.result_final".to_string(), serde_json::json!({ "match_id": s.match_id, "corrected": false }));
    assert_eq!(events(&db).await, std::slice::from_ref(&final_event));

    let g: Vec<_> = games(&db, s.match_id).await;
    let expected = [(1, "s1", "A"), (2, "s2", "B"), (3, "s3", "A"), (4, "s4", "A"), (5, "s5", "A")];
    assert_eq!(g, expected.map(|(n, st, w)| (n, st.to_string(), w.to_string())));
    let comp: i64 = sqlx::query_scalar("select count(*) from game_players where match_id = $1")
        .bind(s.match_id)
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(comp, 5 * 8);
    let npln: Option<String> =
        sqlx::query_scalar("select npln_id from users where id = $1").bind(s.users["a2"]).fetch_one(&db).await.unwrap();
    assert_eq!(npln.as_deref(), Some("n-a2"));

    let kept: Vec<(String, Option<i32>)> =
        sqlx::query_as("select battle_id, game_number from imported_battles where match_id = $1 order by battle_id")
            .bind(s.match_id)
            .fetch_all(&db)
            .await
            .unwrap();
    assert_eq!(kept.iter().map(|k| k.0.as_str()).collect::<Vec<_>>(), ["bt-20", "bt-30", "bt-40", "bt-5", "bt-50"]);
    assert!(kept.iter().all(|k| k.1.is_some()));

    // Match validé : plus interrogé, plus annoncé.
    cycle(&db, &fake, 70).await;
    assert_eq!(fake.tokens.borrow().len(), 2);
    assert_eq!(events(&db).await, [final_event]);
}

/// Pré-saison (cartes imposées, saison en inscription) : un match proposé publié ou un match libre s'importe comme un autre.
async fn importe_en_pre_saison(db: PgPool, origin: &str) {
    let s = seed(&db).await;
    let intent = (origin == "proposed").then_some("confirm_level");
    for sql in [
        "update seasons set status = 'registration', first_monday = '2027-02-01', preseason_rounds = 4,
                preseason_first_monday = '2027-01-04', preseason_required = true",
        "update season_teams set division_id = null",
        "update divisions set kind = 'preseason', rank = 0",
    ] {
        sqlx::query(sql).execute(&db).await.unwrap();
    }
    // Un match libre se joue même si sa semaine n'est pas publiée.
    sqlx::query("update weeks set kind = 'preseason', published_at = case when $1 = 'proposed' then starts_at end")
        .bind(origin)
        .execute(&db)
        .await
        .unwrap();
    sqlx::query(
        "update matches set kind = 'preseason', preseason_origin = $1::match_origin, preseason_intent = $2::match_intent",
    )
    .bind(origin)
    .bind(intent)
    .execute(&db)
    .await
    .unwrap();
    let fake = Fake::new((0..4).map(|i| battle(i * 10, STAGES[i as usize], Side::A)).collect());
    assert_eq!(cycle(&db, &fake, 45).await, vec![(s.match_id, Import(Decided(Validate)))]);
    assert_eq!(status(&db, s.match_id).await, "validated");
    assert_eq!(games(&db, s.match_id).await.len(), 4);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn match_propose_de_pre_saison_importe(db: PgPool) {
    importe_en_pre_saison(db, "proposed").await;
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn match_libre_de_pre_saison_importe(db: PgPool) {
    importe_en_pre_saison(db, "free").await;
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn score_manuel_divergent_l_import_fait_foi(db: PgPool) {
    let s = seed(&db).await;
    sqlx::query("update matches set status = 'awaiting_validation' where id = $1").bind(s.match_id).execute(&db).await.unwrap();
    for n in 1..=4 {
        sqlx::query(
            "insert into games (organization_id, match_id, number, mode, stage, winner) values ($1, $2, $3, 'SZ', $4, 'B')",
        )
        .bind(s.org)
        .bind(s.match_id)
        .bind(n)
        .bind(format!("s{n}"))
        .execute(&db)
        .await
        .unwrap();
    }
    let fake = Fake::new((0..4).map(|i| battle(i * 10, STAGES[i as usize], Side::A)).collect());
    assert_eq!(cycle(&db, &fake, 45).await, vec![(s.match_id, Import(Decided(ValidateDivergent)))]);
    assert!(games(&db, s.match_id).await.iter().all(|g| g.2 == "A"));
    let expected = serde_json::json!({ "match_id": s.match_id, "manual": { "a": 0, "b": 4 } });
    let final_event = serde_json::json!({ "match_id": s.match_id, "corrected": false });
    assert_eq!(
        events(&db).await,
        [("match.import_divergent".to_string(), expected), ("match.result_final".to_string(), final_event)]
    );
    // Même décision rejouée (match déjà validé) : rien de plus.
    let ids: Vec<String> = (0..4).map(|i| format!("bt-{}", i * 10)).collect();
    assert_eq!(select_battles_by_staff(&db, s.match_id, s.staff, &ids).await.unwrap(), Decided(Validate));
    assert_eq!(events(&db).await.len(), 2);
}

/// Événements refusés au commit : la transaction de l'import échoue (constraint trigger différé).
async fn fail_on_bot_event_commit(db: &PgPool) {
    for sql in [
        "create function boom() returns trigger language plpgsql as $$ begin raise exception 'boom'; end $$",
        "create constraint trigger boom after insert on bot_events deferrable initially deferred for each row execute function boom()",
    ] {
        sqlx::query(sql).execute(db).await.unwrap();
    }
}

/// Litige de l'import en échec au commit : ni litige, ni statut, ni événement.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn rollback_litige_aucun_evenement(db: PgPool) {
    let s = seed(&db).await;
    fail_on_bot_event_commit(&db).await;
    let mut with_ringer = seen(&["a1", "a2", "a3"]);
    with_ringer.push(ImportedPlayer { npln_id: "n-zz".into(), name: "Ringer#9".into() });
    let fake = Fake::new(vec![
        battle(0, "s1", Side::A),
        battle_with(10, "s2", Side::A, with_ringer),
        battle(20, "s3", Side::A),
        battle(30, "s4", Side::A),
    ]);
    assert!(matches!(cycle(&db, &fake, 45).await[0].1, CycleOutcome::Error(_)));
    assert_eq!(status(&db, s.match_id).await, "scheduled");
    let n: i64 = sqlx::query_scalar("select count(*) from disputes").fetch_one(&db).await.unwrap();
    assert_eq!(n, 0);
    assert!(events(&db).await.is_empty());
}

/// Échec à la validation de la transaction (après l'enfilage) : ni décision, ni événement.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn rollback_aucun_evenement(db: PgPool) {
    let s = seed(&db).await;
    sqlx::query("update matches set status = 'awaiting_validation' where id = $1").bind(s.match_id).execute(&db).await.unwrap();
    for n in 1..=4 {
        sqlx::query(
            "insert into games (organization_id, match_id, number, mode, stage, winner) values ($1, $2, $3, 'SZ', $4, 'B')",
        )
        .bind(s.org)
        .bind(s.match_id)
        .bind(n)
        .bind(format!("s{n}"))
        .execute(&db)
        .await
        .unwrap();
    }
    fail_on_bot_event_commit(&db).await;
    let fake = Fake::new((0..4).map(|i| battle(i * 10, STAGES[i as usize], Side::A)).collect());
    assert!(matches!(cycle(&db, &fake, 45).await[0].1, CycleOutcome::Error(_)));
    assert_eq!(status(&db, s.match_id).await, "awaiting_validation");
    assert!(events(&db).await.is_empty());
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn joueur_non_inscrit_litige_staff(db: PgPool) {
    let s = seed(&db).await;
    let mut with_ringer = seen(&["a1", "a2", "a3"]);
    with_ringer.push(ImportedPlayer { npln_id: "n-zz".into(), name: "Ringer#9".into() });
    let fake = Fake::new(vec![
        battle(0, "s1", Side::A),
        battle_with(10, "s2", Side::A, with_ringer),
        battle(20, "s3", Side::A),
        battle(30, "s4", Side::A),
    ]);
    assert_eq!(cycle(&db, &fake, 45).await, vec![(s.match_id, Import(Decided(DisputeUnregistered)))]);
    assert_eq!(status(&db, s.match_id).await, "disputed");
    let (opened_by, st, details): (Option<Uuid>, String, serde_json::Value) =
        sqlx::query_as("select opened_by, status::text, details from disputes where match_id = $1")
            .bind(s.match_id)
            .fetch_one(&db)
            .await
            .unwrap();
    assert_eq!((opened_by, st.as_str()), (None, "open"));
    let dispute: Uuid = sqlx::query_scalar("select id from disputes").fetch_one(&db).await.unwrap();
    let expected = serde_json::json!({ "match_id": s.match_id, "dispute_id": dispute });
    assert_eq!(events(&db).await, [("dispute.opened".to_string(), expected)]);
    // Le staff resélectionne les mêmes parties : déjà en litige, ni second litige ni second événement.
    let ids: Vec<String> = [0, 10, 20, 30].map(|m| format!("bt-{m}")).into();
    assert_eq!(select_battles_by_staff(&db, s.match_id, s.staff, &ids).await.unwrap(), Decided(DisputeUnregistered));
    assert_eq!(events(&db).await.len(), 1);
    let n: i64 = sqlx::query_scalar("select count(*) from disputes").fetch_one(&db).await.unwrap();
    assert_eq!(n, 1);
    assert_eq!(
        details,
        serde_json::json!({ "unregistered": [{ "gameNumber": 2, "side": "A", "player": { "nplnId": "n-zz", "name": "Ringer#9" } }] })
    );
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn aucun_joueur_lie_pas_d_import(db: PgPool) {
    let s = seed(&db).await;
    sqlx::query("delete from nintendo_links").execute(&db).await.unwrap();
    let fake = Fake::new(vec![battle(5, "s1", Side::A)]);
    assert_eq!(cycle(&db, &fake, 10).await, vec![(s.match_id, NoLinkedPlayer)]);
    assert!(fake.tokens.borrow().is_empty());
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn secours_staff_selection_puis_validation(db: PgPool) {
    let s = seed(&db).await;
    // Cartes non prévues : l'import n'associe rien.
    let fake = Fake::new([5, 15, 25, 35].into_iter().map(|m| battle(m, "s9", Side::A)).collect());
    assert_eq!(cycle(&db, &fake, 40).await, vec![(s.match_id, Import(Pending))]);

    let ids = ["bt-5", "bt-15", "bt-25", "bt-35"].map(String::from);
    assert_eq!(select_battles_by_staff(&db, s.match_id, s.staff, &ids).await.unwrap(), Decided(Validate));
    let expected = (1..=4).map(|n| (n, "s9".to_string(), "A".to_string())).collect::<Vec<_>>();
    assert_eq!(games(&db, s.match_id).await, expected);
    assert_eq!(status(&db, s.match_id).await, "validated");
    let final_event = ("match.result_final".to_string(), serde_json::json!({ "match_id": s.match_id, "corrected": false }));
    assert_eq!(events(&db).await, std::slice::from_ref(&final_event));
    // Sélection rejouée sur le match validé : pas de seconde annonce.
    assert_eq!(select_battles_by_staff(&db, s.match_id, s.staff, &ids).await.unwrap(), Decided(Validate));
    assert_eq!(events(&db).await, [final_event]);
}

/// Validation par sélection du staff en échec au commit : ni statut, ni événement.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn secours_staff_rollback_aucun_evenement(db: PgPool) {
    let s = seed(&db).await;
    let fake = Fake::new([5, 15, 25, 35].into_iter().map(|m| battle(m, "s9", Side::A)).collect());
    assert_eq!(cycle(&db, &fake, 40).await, vec![(s.match_id, Import(Pending))]);
    fail_on_bot_event_commit(&db).await;
    let ids = ["bt-5", "bt-15", "bt-25", "bt-35"].map(String::from);
    assert!(select_battles_by_staff(&db, s.match_id, s.staff, &ids).await.is_err());
    assert_eq!(status(&db, s.match_id).await, "scheduled");
    assert!(events(&db).await.is_empty());
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn sources_alternees_progression_cumulee(db: PgPool) {
    let s = seed(&db).await;
    let all: Vec<_> = (0..4).map(|i| battle(i * 10, STAGES[i as usize], Side::A)).collect();
    let client = PerToken(HashMap::from([
        ("token-a1", all[0..2].iter().map(|f| seen_by("a1", f)).collect()),
        ("token-b1", all[1..4].iter().map(|f| seen_by("b1", f)).collect()),
    ]));
    let first = cycle(&db, &client, 35).await;
    let second = cycle(&db, &client, 40).await;
    assert_eq!([first[0].1.clone(), second[0].1.clone()], [Import(Pending), Import(Decided(Validate))]);
    assert_eq!(games(&db, s.match_id).await.len(), 4);
    let n: i64 = sqlx::query_scalar("select count(*) from imported_battles where match_id = $1")
        .bind(s.match_id)
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(n, 4);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn imports_divergents_litige_staff(db: PgPool) {
    let s = seed(&db).await;
    let all: Vec<_> = (0..4).map(|i| battle(i * 10, STAGES[i as usize], Side::A)).collect();
    let mut flipped = all[0].clone();
    flipped.battle.winner = 1;
    let mut b1 = vec![seen_by("b1", &flipped)];
    b1.extend(all[1..].iter().map(|f| seen_by("b1", f)));
    let client = PerToken(HashMap::from([("token-a1", vec![seen_by("a1", &all[0])]), ("token-b1", b1)]));
    cycle(&db, &client, 35).await;
    cycle(&db, &client, 40).await;
    assert_eq!(status(&db, s.match_id).await, "disputed");
    let reason: String =
        sqlx::query_scalar("select reason from disputes where match_id = $1").bind(s.match_id).fetch_one(&db).await.unwrap();
    assert_eq!(reason, "Imports divergents");
    let kinds: Vec<String> = events(&db).await.into_iter().map(|e| e.0).collect();
    assert_eq!(kinds, ["dispute.opened"]);
}

/// Parties sur une carte non prévue (aucune association), puis match posé dans l'état `status` avec 4 manches gagnées
/// par B (score saisi à la main) ; renvoie les parties à sélectionner (4 victoires de A).
async fn staff_case(db: &PgPool, s: &Seeded, status: &str) -> [String; 4] {
    let fake = Fake::new([5, 15, 25, 35].into_iter().map(|m| battle(m, "s9", Side::A)).collect());
    assert_eq!(cycle(db, &fake, 40).await, vec![(s.match_id, Import(Pending))]);
    sqlx::query(
        "update matches set status = $2::match_status, forfeit_loser = case when $2 = 'forfeit' then 'A' end where id = $1",
    )
    .bind(s.match_id)
    .bind(status)
    .execute(db)
    .await
    .unwrap();
    for n in 1..=4 {
        sqlx::query(
            "insert into games (organization_id, match_id, number, mode, stage, winner) values ($1, $2, $3, 'SZ', $4, 'B')",
        )
        .bind(s.org)
        .bind(s.match_id)
        .bind(n)
        .bind(format!("s{n}"))
        .execute(db)
        .await
        .unwrap();
    }
    ["bt-5", "bt-15", "bt-25", "bt-35"].map(String::from)
}

fn result_final(s: &Seeded, corrected: bool) -> (String, serde_json::Value) {
    ("match.result_final".to_string(), serde_json::json!({ "match_id": s.match_id, "corrected": corrected }))
}

/// Forfait remplacé par la sélection du staff : forfait effacé, annonce corrigée.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn secours_staff_remplace_un_forfait(db: PgPool) {
    let s = seed(&db).await;
    let ids = staff_case(&db, &s, "forfeit").await;
    sqlx::query("delete from games").execute(&db).await.unwrap();
    assert_eq!(select_battles_by_staff(&db, s.match_id, s.staff, &ids).await.unwrap(), Decided(Validate));
    assert_eq!(status(&db, s.match_id).await, "validated");
    let cols: (Option<String>, Option<i32>, Option<i32>) =
        sqlx::query_as("select forfeit_loser, historical_score_a, historical_score_b from matches where id = $1")
            .bind(s.match_id)
            .fetch_one(&db)
            .await
            .unwrap();
    assert_eq!(cols, (None, None, None));
    assert_eq!(events(&db).await, [result_final(&s, true)]);
}

/// Sélection complète sur un match validé : annonce corrigée si le résultat change, rien s'il est identique.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn secours_staff_corrige_un_match_valide(db: PgPool) {
    let s = seed(&db).await;
    let ids = staff_case(&db, &s, "validated").await;
    assert_eq!(select_battles_by_staff(&db, s.match_id, s.staff, &ids).await.unwrap(), Decided(ValidateDivergent));
    assert!(games(&db, s.match_id).await.iter().all(|g| g.2 == "A"));
    assert_eq!(events(&db).await, [result_final(&s, true)]);
    assert_eq!(select_battles_by_staff(&db, s.match_id, s.staff, &ids).await.unwrap(), Decided(Validate));
    assert_eq!(events(&db).await, [result_final(&s, true)]);
}

/// Playoffs : la sélection ne peut pas inverser le vainqueur d'un tour déjà suivi.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn secours_staff_playoff_tour_suivant_refuse(db: PgPool) {
    let s = seed(&db).await;
    let ids = staff_case(&db, &s, "validated").await;
    sqlx::query("update matches set kind = 'playoff', playoff_round = 1, playoff_position = 1").execute(&db).await.unwrap();
    sqlx::query(
        "insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id, status, kind, playoff_round, playoff_position)
         select organization_id, division_id, week_id, week_id, team_a_id, team_b_id, 'unscheduled', 'playoff', 2, 1
         from matches where id = $1",
    )
    .bind(s.match_id)
    .execute(&db)
    .await
    .unwrap();
    let err = select_battles_by_staff(&db, s.match_id, s.staff, &ids).await.unwrap_err();
    assert!(matches!(err, splat_db::Error::InvalidTransition(_)), "{err:?}");
    assert!(games(&db, s.match_id).await.iter().all(|g| g.2 == "B"));
    assert!(events(&db).await.is_empty());
}

/// Joueur non inscrit dans la sélection sur un forfait : refus métier, forfait conservé, rien d'enfilé.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn secours_staff_litige_sur_forfait_refuse(db: PgPool) {
    let s = seed(&db).await;
    let mut with_ringer = seen(&["a1", "a2", "a3"]);
    with_ringer.push(ImportedPlayer { npln_id: "n-zz".into(), name: "Ringer#9".into() });
    let mut history: Vec<_> = [5, 25, 35].into_iter().map(|m| battle(m, "s9", Side::A)).collect();
    history.insert(1, battle_with(15, "s9", Side::A, with_ringer));
    let fake = Fake::new(history);
    assert_eq!(cycle(&db, &fake, 40).await, vec![(s.match_id, Import(Pending))]);
    sqlx::query("update matches set status = 'forfeit', forfeit_loser = 'B' where id = $1")
        .bind(s.match_id)
        .execute(&db)
        .await
        .unwrap();
    let ids = ["bt-5", "bt-15", "bt-25", "bt-35"].map(String::from);
    let err = select_battles_by_staff(&db, s.match_id, s.staff, &ids).await.unwrap_err();
    assert!(matches!(&err, splat_db::Error::InvalidTransition(m) if m.contains("le forfait")), "{err:?}");
    assert_eq!(status(&db, s.match_id).await, "forfeit");
    let loser: Option<String> =
        sqlx::query_scalar("select forfeit_loser from matches where id = $1").bind(s.match_id).fetch_one(&db).await.unwrap();
    assert_eq!(loser.as_deref(), Some("B"));
    assert!(games(&db, s.match_id).await.is_empty());
    assert!(events(&db).await.is_empty());
}

/// Litige tranché par la sélection du staff : litige fermé à son nom, résultat annoncé.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn secours_staff_ferme_le_litige(db: PgPool) {
    let s = seed(&db).await;
    let ids = staff_case(&db, &s, "disputed").await;
    sqlx::query("insert into disputes (organization_id, match_id, reason) values ($1, $2, 'Score contesté')")
        .bind(s.org)
        .bind(s.match_id)
        .execute(&db)
        .await
        .unwrap();
    // Score saisi (0-4) contredit par la sélection : divergence signalée, puis annonce.
    assert_eq!(select_battles_by_staff(&db, s.match_id, s.staff, &ids).await.unwrap(), Decided(ValidateDivergent));
    assert_eq!(status(&db, s.match_id).await, "validated");
    let (st, by): (String, Option<Uuid>) =
        sqlx::query_as("select status::text, resolved_by from disputes").fetch_one(&db).await.unwrap();
    assert_eq!((st.as_str(), by), ("resolved", Some(s.staff)));
    let divergent = serde_json::json!({ "match_id": s.match_id, "manual": { "a": 0, "b": 4 } });
    assert_eq!(events(&db).await, [("match.import_divergent".to_string(), divergent), result_final(&s, false)]);
}

struct Revoked;

impl SplatNetClient for Revoked {
    async fn fetch_private_battles(&self, _: &str, _: Timestamp) -> Result<Vec<FetchedBattle>, FetchError> {
        Err(FetchError::Revoked)
    }
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn jeton_revoque_supprime_la_liaison(db: PgPool) {
    seed(&db).await;
    let outcome = cycle(&db, &Revoked, 0).await.remove(0).1;
    let CycleOutcome::LinkRevoked(user) = outcome else { panic!("{outcome:?}") };
    let left: Vec<Uuid> = sqlx::query_scalar("select user_id from nintendo_links").fetch_all(&db).await.unwrap();
    assert_eq!(left.len(), 1, "seule la liaison révoquée disparaît");
    assert!(!left.contains(&user));
}
