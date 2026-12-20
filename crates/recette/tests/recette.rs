//! Garde-fou, recensement des dates et parcours de l'outil de recette. Données de test : requêtes non vérifiées.

use std::collections::BTreeSet;

use jiff::{SignedDuration, Timestamp};
use splat_core::Mode;
use splat_core::splatoon::STAGES;
use splat_db::week_config::{WeekConfig, WeekPool, set_season_week_config};
use splat_db::{MatchStatus, SeasonStatus, admin, moves, placement, players, postponements, season, slots, standings, teams};
use splat_recette as r;
use sqlx::postgres::PgConnectOptions;
use sqlx::{AssertSqlSafe, PgPool};
use uuid::Uuid;

fn amorce() -> r::Amorce {
    r::Amorce {
        guild_id: "1".into(),
        admin_role_id: "2".into(),
        staff_role_id: "3".into(),
        premier_lundi: Some("2027-01-04".into()),
    }
}

/// Base jetable dont le nom finit par `_recette` (celles de `#[sqlx::test]` ne passent pas le garde-fou), migrée.
struct BaseRecette {
    db: PgPool,
    admin: PgPool,
    nom: String,
}

impl BaseRecette {
    async fn new() -> BaseRecette {
        let url = std::env::var("DATABASE_URL").expect("DATABASE_URL");
        let admin = PgPool::connect(&url).await.unwrap();
        let nom = format!("t{}_recette", Uuid::new_v4().simple());
        sqlx::query(AssertSqlSafe(format!("create database {nom}"))).execute(&admin).await.unwrap();
        let opts: PgConnectOptions = url.parse().unwrap();
        let db = PgPool::connect_with(opts.database(&nom)).await.unwrap();
        splat_db::MIGRATOR.run(&db).await.unwrap();
        BaseRecette { db, admin, nom }
    }

    async fn drop(self) {
        self.db.close().await;
        sqlx::query(AssertSqlSafe(format!("drop database {} with (force)", self.nom))).execute(&self.admin).await.unwrap();
    }
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn refuse_une_base_hors_recette(db: PgPool) {
    let e = r::amorcer(&db, &amorce(), Timestamp::now()).await.err().expect("refus attendu").to_string();
    assert!(e.contains("n'est pas une base de recette"), "{e}");
    assert_eq!(sqlx::query_scalar::<_, i64>("select count(*) from organizations").fetch_one(&db).await.unwrap(), 0);
    let e = r::ouvrir(db).await.err().expect("refus attendu").to_string();
    assert!(e.contains("n'est pas une base de recette"), "{e}");
}

#[tokio::test]
async fn refuse_une_organisation_non_marquee() {
    let b = BaseRecette::new().await;
    sqlx::query("insert into organizations (discord_guild_id, name) values ('9', 'Ligue')").execute(&b.db).await.unwrap();
    let e = r::ouvrir(b.db.clone()).await.err().expect("refus attendu").to_string();
    assert!(e.contains(r::MARQUEUR), "{e}");
    let e = r::amorcer(&b.db, &amorce(), Timestamp::now()).await.err().expect("refus attendu").to_string();
    assert!(e.contains("déjà une organisation"), "{e}");
    b.drop().await;
}

/// Toute colonne de date du schéma est soit décalée par `avancer`, soit exclue avec une raison.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn recensement_des_dates(db: PgPool) {
    let schema: BTreeSet<(String, String)> = sqlx::query_as(
        "select table_name::text, column_name::text from information_schema.columns
         where table_schema = 'public' and (data_type like 'timestamp%' or data_type = 'date')",
    )
    .fetch_all(&db)
    .await
    .unwrap()
    .into_iter()
    .collect();
    let mut classees = BTreeSet::new();
    for (t, cols) in r::DECALEES {
        for c in *cols {
            assert!(classees.insert((t.to_string(), c.to_string())), "{t}.{c} en double");
        }
    }
    for (t, c, _) in r::EXCLUES {
        assert!(classees.insert((t.to_string(), c.to_string())), "{t}.{c} en double");
    }
    assert_eq!(schema, classees, "colonne de date non classée (DECALEES ou EXCLUES)");
}

#[test]
fn score_en_manches() {
    use splat_core::Side::{A, B};
    assert_eq!(r::manches("4-2").unwrap(), [B, B, A, A, A, A]);
    assert_eq!(r::manches("1-4").unwrap(), [A, B, B, B, B]);
    assert!(r::manches("4-4").is_err() && r::manches("3-2").is_err() && r::manches("42").is_err());
    assert!(r::est_fictif("1000011") && !r::est_fictif("4194304") && !r::est_fictif("0") && !r::est_fictif("123456789012345678"));
}

fn imposed() -> WeekConfig {
    WeekConfig::Imposed { games: (1..=7).map(|n| (n, Mode::SZ, STAGES[n as usize].id.to_string())).collect() }
}

fn pickban() -> WeekConfig {
    WeekConfig::Pickban {
        game0_stage: STAGES[0].id.into(),
        bans_per_turn: 1,
        games: (1..=7).map(|n| (n, Mode::SZ)).collect(),
        pools: vec![WeekPool { mode: Mode::SZ, stages: None }],
    }
}

async fn statut(db: &PgPool, m: Uuid) -> MatchStatus {
    sqlx::query_scalar("select status from matches where id = $1").bind(m).fetch_one(db).await.unwrap()
}

/// Match de la semaine `index` en division 1 : celui du propriétaire ou un match entre fictifs.
async fn match_d1(db: &PgPool, index: i32, proprio: Uuid, du_proprio: bool) -> Uuid {
    sqlx::query_scalar(
        "select m.id from matches m join weeks w on w.id = m.week_id join divisions d on d.id = m.division_id
         where d.rank = 1 and w.index = $1
           and ($2 = any(array[m.team_a_id, m.team_b_id])) = $3",
    )
    .bind(index)
    .bind(proprio)
    .bind(du_proprio)
    .fetch_one(db)
    .await
    .unwrap()
}

/// Parcours du guide, le propriétaire étant joué ici par les services du site.
#[tokio::test]
async fn saison_amorcee_avancee_et_jouee() {
    let b = BaseRecette::new().await;
    let db = &b.db;
    // Premier lundi par défaut (le prochain) : la semaine 1 est toujours à venir, quelle que soit la date du test.
    let t0 = Timestamp::now();
    let rec = r::amorcer(db, &r::Amorce { premier_lundi: None, ..amorce() }, t0).await.unwrap();
    let n = |sql: &'static str| async move { sqlx::query_scalar::<_, i64>(sql).fetch_one(db).await.unwrap() };
    assert_eq!(n("select count(*) from season_teams").await, 7);
    assert_eq!(n("select count(*) from roster_entries").await, 30);
    assert_eq!(n("select count(*) from users").await, 33);
    assert_eq!(n("select count(*) from bot_events where kind = 'division.created'").await, 2);
    assert_eq!(n("select count(*) from users where discord_id::bigint >= 4194304").await, 0, "snowflakes fictifs");

    // Le propriétaire (compte réel) : inscription, équipe, invitation acceptée par les trois agents libres.
    let season: Uuid = sqlx::query_scalar("select id from seasons").fetch_one(db).await.unwrap();
    let me = standings::upsert_discord_user(db, "123456789012345678", "proprio").await.unwrap();
    players::declare_in_game_name(db, me, "Proprio#1234", t0).await.unwrap();
    let mine = teams::create_team_for_season(db, season, "Équipe du proprio", me, t0).await.unwrap().season_team_id;
    let (token, _) = teams::create_invite(db, mine, me, t0).await.unwrap();
    for p in ["Libre1#0081", "Libre2#0082", "Libre3#0083"] {
        r::rejoindre(&rec, &format!("http://localhost:3000/invitations/{token}"), p, t0).await.unwrap();
    }
    assert!(r::rejoindre(&rec, &token, "Proprio#1234", t0).await.unwrap_err().to_string().contains("pas un joueur fictif"));

    // Placement, calendrier, semaines (S2 en pick/ban), démarrage.
    let divs: Vec<Uuid> = sqlx::query_scalar("select id from divisions order by rank").fetch_all(db).await.unwrap();
    let st = |name: &'static str| async move {
        sqlx::query_scalar::<_, Uuid>("select st.id from season_teams st join teams t on t.id = st.team_id where t.name = $1")
            .bind(name)
            .fetch_one(db)
            .await
            .unwrap()
    };
    let mut assignments = vec![(mine, Some(divs[0]))];
    for (name, d) in [("Fictifs Alpha", 0), ("Fictifs Bravo", 0), ("Fictifs Charlie", 0), ("Fictifs Delta", 1)] {
        assignments.push((st(name).await, Some(divs[d])));
    }
    for name in ["Fictifs Echo", "Fictifs Foxtrot", "Fictifs Golf"] {
        assignments.push((st(name).await, Some(divs[1])));
    }
    placement::assign_season_teams(db, season, &assignments).await.unwrap();
    for d in &divs {
        assert_eq!(season::generate_division_schedule(db, *d).await.unwrap(), (4, 6));
    }
    for (i, c) in [imposed(), pickban(), imposed(), imposed()].iter().enumerate() {
        set_season_week_config(db, season, i as i32 + 1, c).await.unwrap();
    }
    admin::set_season_status(db, season, SeasonStatus::Running).await.unwrap();

    // Semaine 1 : on y saute, le propriétaire propose, le fictif accepte, saisit ; le propriétaire valide.
    let now = Timestamp::now();
    let secs = r::secondes_jusqu_a_semaine(&rec, 1, now).await.unwrap();
    let start_before: Timestamp =
        sqlx::query_scalar::<_, jiff_sqlx::Timestamp>("select min(starts_at) from weeks where index = 1")
            .fetch_one(db)
            .await
            .unwrap()
            .to_jiff();
    let ign_before: Timestamp = sqlx::query_scalar::<_, jiff_sqlx::Timestamp>(
        "select valid_from from in_game_names n join users u on u.id = n.user_id where u.discord_username = 'proprio'",
    )
    .fetch_one(db)
    .await
    .unwrap()
    .to_jiff();
    r::avancer(&rec, secs).await.unwrap();
    let start_after: Timestamp =
        sqlx::query_scalar::<_, jiff_sqlx::Timestamp>("select min(starts_at) from weeks where index = 1")
            .fetch_one(db)
            .await
            .unwrap()
            .to_jiff();
    assert_eq!(start_before.duration_since(start_after), SignedDuration::from_secs(secs));
    assert!(start_after < now && now.duration_since(start_after) <= SignedDuration::from_secs(61));
    let ign_after: Timestamp = sqlx::query_scalar::<_, jiff_sqlx::Timestamp>(
        "select valid_from from in_game_names n join users u on u.id = n.user_id where u.discord_username = 'proprio'",
    )
    .fetch_one(db)
    .await
    .unwrap()
    .to_jiff();
    assert_eq!(ign_before.duration_since(ign_after), SignedDuration::from_secs(secs));
    assert!(r::secondes_jusqu_a_semaine(&rec, 1, now).await.is_err(), "semaine déjà commencée");
    assert_eq!(r::lister_matchs(&rec).await.unwrap().len(), 12);

    let now = Timestamp::now();
    let m1 = match_d1(db, 1, mine, true).await;
    slots::propose_slot(db, m1, me, now + SignedDuration::from_hours(2), now, splat_db::bot_events::Origin::Site).await.unwrap();
    r::accepter_creneau(&rec, m1, now).await.unwrap();
    assert_eq!(statut(db, m1).await, MatchStatus::Scheduled);
    r::saisir_score(&rec, m1, "2-4", None, now).await.unwrap();
    assert_eq!(statut(db, m1).await, MatchStatus::AwaitingValidation);
    splat_db::scores::confirm_score(db, m1, me, now).await.unwrap();
    assert_eq!(statut(db, m1).await, MatchStatus::Validated);

    let f1 = match_d1(db, 1, mine, false).await;
    r::jouer(&rec, f1, "4-3", now).await.unwrap();
    assert_eq!(statut(db, f1).await, MatchStatus::Validated);
    assert!(r::jouer(&rec, m1, "4-0", now).await.unwrap_err().to_string().contains("compte réel"));

    // Semaine 2 (pick/ban) : match entre fictifs joué jusqu'au bout ; report du propriétaire accepté par le fictif.
    let secs = r::secondes_jusqu_a_semaine(&rec, 2, now).await.unwrap();
    r::avancer(&rec, secs).await.unwrap();
    let now = Timestamp::now();
    let f2 = match_d1(db, 2, mine, false).await;
    r::jouer(&rec, f2, "0-4", now).await.unwrap();
    assert_eq!(statut(db, f2).await, MatchStatus::Validated);
    assert_eq!(
        n("select count(*) from games where number >= 1 and match_id in (select id from matches where status = 'validated')")
            .await,
        6 + 7 + 4
    );

    let m2 = match_d1(db, 2, mine, true).await;
    r::proposer_creneau(&rec, m2, 90, None, now).await.unwrap();
    postponements::request_postponement(db, m2, me, now).await.unwrap();
    r::accepter_report(&rec, m2).await.unwrap();
    assert_eq!(n("select count(*) from postponements where status = 'pending_staff'").await, 1);

    // Mouvements : transfert accepté par le joueur, départ demandé ; tous deux attendent le staff.
    moves::request_join(
        db,
        mine,
        sqlx::query_scalar("select user_id from in_game_names where name = 'Alpha5#0015'").fetch_one(db).await.unwrap(),
        me,
        now,
    )
    .await
    .unwrap();
    r::repondre_transfert(&rec, "Alpha5#0015", true, now).await.unwrap();
    r::quitter_equipe(&rec, "Bravo5#0025", now).await.unwrap();
    assert_eq!(n("select count(*) from roster_moves where status = 'pending_staff'").await, 2);

    let avant = n("select count(*) from organizations").await;
    assert_eq!(avant, 1);
    b.drop().await;
}
