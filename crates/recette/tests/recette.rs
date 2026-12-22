//! Garde-fou, recensement des dates et parcours de l'outil de recette. Données de test : requêtes non vérifiées.

use std::collections::BTreeSet;
use std::future::Future;

use jiff::{SignedDuration, Timestamp};
use splat_core::Mode;
use splat_core::splatoon::STAGES;
use splat_db::week_config::{WeekConfig, WeekPool, set_season_week_config};
use splat_db::{
    MatchStatus, SeasonStatus, admin, moves, players, playoffs, postponements, season, second_seeding, slots, standings, teams,
};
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

/// Base jetable dont le nom finit par `_recette` (celles de `#[sqlx::test]` ne passent pas le garde-fou), migrée, puis
/// supprimée même si le test échoue (le corps tourne dans une tâche : sa panique est relancée après la suppression).
async fn avec_base_recette<F, Fut>(test: F)
where
    F: FnOnce(PgPool) -> Fut,
    Fut: Future<Output = ()> + Send + 'static,
{
    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL");
    let admin = PgPool::connect(&url).await.unwrap();
    let nom = format!("t{}_recette", Uuid::new_v4().simple());
    sqlx::query(AssertSqlSafe(format!("create database {nom}"))).execute(&admin).await.unwrap();
    let opts: PgConnectOptions = url.parse().unwrap();
    let db = PgPool::connect_with(opts.database(&nom)).await.unwrap();
    splat_db::MIGRATOR.run(&db).await.unwrap();
    let resultat = tokio::spawn(test(db.clone())).await;
    db.close().await;
    sqlx::query(AssertSqlSafe(format!("drop database {nom} with (force)"))).execute(&admin).await.unwrap();
    if let Err(e) = resultat {
        std::panic::resume_unwind(e.into_panic());
    }
}

async fn compte(db: &PgPool, sql: &'static str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(db).await.unwrap()
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn refuse_une_base_hors_recette(db: PgPool) {
    let e = r::amorcer(&db, &amorce(), Timestamp::now()).await.err().expect("refus attendu").to_string();
    assert!(e.contains("n'est pas une base de recette"), "{e}");
    assert_eq!(compte(&db, "select count(*) from organizations").await, 0);
    let e = r::ouvrir(db).await.err().expect("refus attendu").to_string();
    assert!(e.contains("n'est pas une base de recette"), "{e}");
}

#[tokio::test]
async fn refuse_une_organisation_non_marquee() {
    avec_base_recette(|db| async move {
        sqlx::query("insert into organizations (discord_guild_id, name) values ('9', 'Ligue')").execute(&db).await.unwrap();
        let e = r::ouvrir(db.clone()).await.err().expect("refus attendu").to_string();
        assert!(e.contains(r::MARQUEUR), "{e}");
        let e = r::amorcer(&db, &amorce(), Timestamp::now()).await.err().expect("refus attendu").to_string();
        assert!(e.contains("déjà une organisation"), "{e}");
    })
    .await;
}

#[tokio::test]
async fn refuse_plusieurs_organisations_meme_marquees() {
    avec_base_recette(|db| async move {
        r::amorcer(&db, &amorce(), Timestamp::now()).await.unwrap();
        sqlx::query("insert into organizations (discord_guild_id, name) values ('9', 'Autre [RECETTE]')")
            .execute(&db)
            .await
            .unwrap();
        let e = r::ouvrir(db.clone()).await.err().expect("refus attendu").to_string();
        assert!(e.contains("une seule organisation"), "{e}");
    })
    .await;
}

/// L'annulation (appelée par `amorcer` en cas d'échec) remet la base à vide : l'amorçage peut être relancé.
#[tokio::test]
async fn annulation_de_l_amorcage() {
    avec_base_recette(|db| async move {
        let rec = r::amorcer(&db, &amorce(), Timestamp::now()).await.unwrap();
        r::annuler(&db, rec.org).await.unwrap();
        for sql in ["select count(*) from organizations", "select count(*) from bot_events", "select count(*) from teams"] {
            assert_eq!(compte(&db, sql).await, 0, "{sql}");
        }
        r::amorcer(&db, &amorce(), Timestamp::now()).await.unwrap();
        assert_eq!(compte(&db, "select count(*) from season_teams").await, 7);
    })
    .await;
}

/// Toute colonne de date du schéma est décalée par `avancer`, recalée par semaines entières, ou exclue avec une raison.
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
    let mut classer = |t: &str, c: &str| assert!(classees.insert((t.to_string(), c.to_string())), "{t}.{c} en double");
    for (t, cols) in r::DECALEES {
        cols.iter().for_each(|c| classer(t, c));
    }
    r::RECALEES.iter().for_each(|(t, c)| classer(t, c));
    r::EXCLUES.iter().for_each(|(t, c, _)| classer(t, c));
    assert_eq!(schema, classees, "colonne de date non classée (DECALEES, RECALEES ou EXCLUES)");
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

async fn ts(db: &PgPool, sql: &'static str) -> Timestamp {
    sqlx::query_scalar::<_, jiff_sqlx::Timestamp>(sql).fetch_one(db).await.unwrap().to_jiff()
}

struct Saison {
    rec: r::Recette,
    season: Uuid,
    me: Uuid,
    mine: Uuid,
    divs: Vec<Uuid>,
}

/// Amorçage, puis ce que le propriétaire fait sur le site : inscription, équipe rejointe par les agents libres,
/// placement (`d1` en division 1, le reste en division 2), calendrier, semaines (S2 en pick/ban), démarrage.
async fn preparer(db: &PgPool, d1: [&str; 4]) -> Saison {
    // Premier lundi par défaut (le prochain) : la semaine 1 est toujours à venir, quelle que soit la date du test.
    let t0 = Timestamp::now();
    let rec = r::amorcer(db, &r::Amorce { premier_lundi: None, ..amorce() }, t0).await.unwrap();
    let season: Uuid = sqlx::query_scalar("select id from seasons").fetch_one(db).await.unwrap();
    let me = standings::upsert_discord_user(db, "123456789012345678", "proprio").await.unwrap();
    players::declare_in_game_name(db, me, "Proprio#1234", t0).await.unwrap();
    let mine = teams::create_team_for_season(db, season, "Équipe du proprio", me, t0).await.unwrap().season_team_id;
    let (token, _) = teams::create_invite(db, mine, me, t0).await.unwrap();
    for p in ["Libre1#0081", "Libre2#0082", "Libre3#0083"] {
        r::rejoindre(&rec, &format!("http://localhost:3000/invitations/{token}"), p, t0).await.unwrap();
    }
    let divs: Vec<Uuid> = sqlx::query_scalar("select id from divisions order by rank").fetch_all(db).await.unwrap();
    let toutes: Vec<(Uuid, String)> =
        sqlx::query_as("select st.id, t.name from season_teams st join teams t on t.id = st.team_id")
            .fetch_all(db)
            .await
            .unwrap();
    let (mut order, d2): (Vec<_>, Vec<_>) = toutes.iter().partition(|(_, n)| d1.contains(&n.as_str()));
    order.extend(d2);
    let order: Vec<Uuid> = order.iter().map(|(id, _)| *id).collect();
    second_seeding::validate_second_seeding(db, season, &order, &[4, 4], None).await.unwrap();
    for d in &divs {
        assert_eq!(season::generate_division_schedule(db, *d).await.unwrap(), (4, 6));
    }
    for (i, c) in [imposed(), pickban(), imposed(), imposed()].iter().enumerate() {
        set_season_week_config(db, season, splat_db::DivisionKind::Division, i as i32 + 1, c).await.unwrap();
    }
    admin::set_season_status(db, season, SeasonStatus::Running).await.unwrap();
    Saison { rec, season, me, mine, divs }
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
    avec_base_recette(|db| async move {
        let db = &db;
        let Saison { rec, me, mine, .. } =
            preparer(db, ["Équipe du proprio", "Fictifs Alpha", "Fictifs Bravo", "Fictifs Charlie"]).await;
        assert_eq!(compte(db, "select count(*) from season_teams").await, 8);
        assert_eq!(compte(db, "select count(*) from roster_entries").await, 34);
        assert_eq!(compte(db, "select count(*) from users").await, 34);
        assert_eq!(compte(db, "select count(*) from bot_events where kind = 'division.created'").await, 2);
        assert_eq!(compte(db, "select count(*) from users where discord_id::bigint >= 4194304").await, 1, "seul le proprio");
        let invite: String = sqlx::query_scalar("select token from team_invites limit 1").fetch_one(db).await.unwrap();
        assert!(
            r::rejoindre(&rec, &invite, "Proprio#1234", Timestamp::now())
                .await
                .unwrap_err()
                .to_string()
                .contains("pas un joueur fictif")
        );

        // Semaine 1 : on y saute, le propriétaire propose, le fictif accepte, saisit ; le propriétaire valide.
        let now = Timestamp::now();
        let secs = r::secondes_jusqu_a_semaine(&rec, 1, now).await.unwrap();
        let debut_avant = ts(db, "select min(starts_at) from weeks where index = 1").await;
        let pseudo_sql =
            "select valid_from from in_game_names n join users u on u.id = n.user_id where u.discord_username = 'proprio'";
        let pseudo_avant = ts(db, pseudo_sql).await;
        r::avancer(&rec, secs).await.unwrap();
        let debut_apres = ts(db, "select min(starts_at) from weeks where index = 1").await;
        assert_eq!(debut_avant.duration_since(debut_apres), SignedDuration::from_secs(secs));
        assert!(debut_apres < now && now.duration_since(debut_apres) <= SignedDuration::from_secs(61));
        assert_eq!(pseudo_avant.duration_since(ts(db, pseudo_sql).await), SignedDuration::from_secs(secs));
        assert!(r::secondes_jusqu_a_semaine(&rec, 1, now).await.is_err(), "semaine déjà commencée");
        assert_eq!(r::lister_matchs(&rec).await.unwrap().len(), 12);

        let now = Timestamp::now();
        let m1 = match_d1(db, 1, mine, true).await;
        slots::propose_slot(db, m1, me, now + SignedDuration::from_hours(2), now, splat_db::bot_events::Origin::Site)
            .await
            .unwrap();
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
        let manches =
            "select count(*) from games where number >= 1 and match_id in (select id from matches where status = 'validated')";
        assert_eq!(compte(db, manches).await, 6 + 7 + 4);

        let m2 = match_d1(db, 2, mine, true).await;
        r::proposer_creneau(&rec, m2, 90, None, now).await.unwrap();
        postponements::request_postponement(db, m2, me, now).await.unwrap();
        r::accepter_report(&rec, m2).await.unwrap();
        assert_eq!(compte(db, "select count(*) from postponements where status = 'pending_staff'").await, 1);

        // Mouvements : transfert accepté par le joueur, départ demandé ; tous deux attendent le staff.
        let alpha5 =
            sqlx::query_scalar("select user_id from in_game_names where name = 'Alpha5#0015'").fetch_one(db).await.unwrap();
        moves::request_join(db, mine, alpha5, me, now).await.unwrap();
        r::repondre_transfert(&rec, "Alpha5#0015", true, now).await.unwrap();
        r::quitter_equipe(&rec, "Bravo5#0025", now).await.unwrap();
        assert_eq!(compte(db, "select count(*) from roster_moves where status = 'pending_staff'").await, 2);
    })
    .await;
}

/// Après plusieurs `avancer`, les semaines de playoffs (calculées depuis `first_monday` par `start_playoffs`)
/// suivent le calendrier décalé, une fois le décalage cumulé ramené à un multiple de 7 jours (`--realigner`).
#[tokio::test]
async fn playoffs_apres_avancer_suivent_le_calendrier() {
    avec_base_recette(|db| async move {
        let db = &db;
        let d1 = ["Fictifs Alpha", "Fictifs Bravo", "Fictifs Charlie", "Fictifs Delta"];
        let Saison { rec, season, divs, .. } = preparer(db, d1).await;
        playoffs::set_division_playoffs(db, divs[0], Some(2)).await.unwrap();
        let lundi = |db: &PgPool| {
            let db = db.clone();
            async move { sqlx::query_scalar::<_, String>("select first_monday::text from seasons").fetch_one(&db).await.unwrap() }
        };
        let lundi_initial = lundi(db).await;
        // Classement sans égalité : l'équipe la plus haute dans `d1` gagne.
        let rang = |nom: &str| d1.iter().position(|n| *n == nom).unwrap();
        for index in 1..=3 {
            let secs = r::secondes_jusqu_a_semaine(&rec, index, Timestamp::now()).await.unwrap();
            r::avancer(&rec, secs).await.unwrap();
            let ms: Vec<(Uuid, String, String)> = sqlx::query_as(
                "select m.id, ta.name, tb.name from matches m join weeks w on w.id = m.week_id
                 join season_teams sa on sa.id = m.team_a_id join teams ta on ta.id = sa.team_id
                 join season_teams sb on sb.id = m.team_b_id join teams tb on tb.id = sb.team_id
                 where m.division_id = $1 and w.index = $2",
            )
            .bind(divs[0])
            .bind(index)
            .fetch_all(db)
            .await
            .unwrap();
            for (m, a, b) in ms {
                r::jouer(&rec, m, if rang(&a) < rang(&b) { "4-1" } else { "1-4" }, Timestamp::now()).await.unwrap();
            }
        }
        assert_ne!(lundi(db).await, lundi_initial, "first_monday recalé par semaines entières");
        let desalignees = r::desalignees(&rec).await.unwrap();
        assert_eq!(desalignees.len(), 1, "décalage cumulé arbitraire (--semaine) : pas un multiple de 7 jours");
        let (_, reste) = r::avancer(&rec, desalignees[0].a_avancer).await.unwrap();
        assert!(reste.is_empty() && r::desalignees(&rec).await.unwrap().is_empty());

        assert_eq!(playoffs::start_playoffs(db, divs[0]).await.unwrap(), (1, 1));
        let semaine = |kind: &'static str| async move {
            sqlx::query_as::<_, (jiff_sqlx::Timestamp, jiff_sqlx::Timestamp)>(
                "select w.starts_at, w.ends_at from weeks w join divisions d on d.id = w.division_id
                 where d.season_id = $1 and d.rank = 1 and w.kind = $2::week_kind",
            )
            .bind(season)
            .bind(kind)
            .fetch_one(db)
            .await
            .unwrap()
        };
        let (_, fin_rattrapage) = semaine("catchup").await;
        let (debut_playoffs, _) = semaine("playoff").await;
        // Contiguës à la milliseconde, à l'heure près si un changement d'heure tombe dans la fenêtre du test.
        let ecart = debut_playoffs.to_jiff().duration_since(fin_rattrapage.to_jiff()) - SignedDuration::from_millis(1);
        assert!(ecart.abs() <= SignedDuration::from_hours(1), "playoffs décalées de {ecart:?}");
    })
    .await;
}
