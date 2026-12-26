//! Garde-fou, recensement des dates et parcours de l'outil de recette. Données de test : requêtes non vérifiées.

use std::collections::BTreeSet;
use std::future::Future;

use jiff::{SignedDuration, Timestamp};
use splat_core::Mode;
use splat_core::playoffs::{PickbanFrom, PlayoffConfig, PlayoffFormat};
use splat_core::splatoon::STAGES;
use splat_db::week_config::{WeekConfig, WeekPool, set_season_week_config};
use splat_db::{
    DivisionKind, MatchStatus, SeasonStatus, admin, closing, moves, players, playoffs, postponements, preseason,
    preseason_challenges as challenges, season, second_seeding, seeding, slots, standings, teams, tournament,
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
        pre_saison: None,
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

/// Durée invalide : refus avant toute écriture, sur une base vide comme sur une base amorcée.
#[tokio::test]
async fn refuse_une_pre_saison_sans_semaine() {
    avec_base_recette(|db| async move {
        for n in [0, -1, 17] {
            let a = r::Amorce { pre_saison: Some(n), premier_lundi: None, ..amorce() };
            let e = r::amorcer(&db, &a, Timestamp::now()).await.err().expect("refus attendu").to_string();
            assert!(e.starts_with("--pre-saison"), "{e}");
        }
        assert_eq!(compte(&db, "select (select count(*) from organizations) + (select count(*) from users)").await, 0);
        let rec = r::amorcer(&db, &amorce(), Timestamp::now()).await.unwrap();
        assert!(r::nouvelle_saison(&rec, 0, Timestamp::now()).await.is_err());
        assert_eq!(compte(&db, "select count(*) from seasons").await, 1);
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
    let mine = teams::create_team_for_season(db, season, "Équipe du proprio", me, None, t0).await.unwrap().season_team_id;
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
    second_seeding::validate_second_seeding(db, season, &order, &[4, 4], None, Timestamp::now()).await.unwrap();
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
        let secs = r::secondes_jusqu_a_semaine(&rec, DivisionKind::Division, 1, now).await.unwrap();
        let debut_avant = ts(db, "select min(starts_at) from weeks where index = 1").await;
        let pseudo_sql =
            "select valid_from from in_game_names n join users u on u.id = n.user_id where u.discord_username = 'proprio'";
        let pseudo_avant = ts(db, pseudo_sql).await;
        r::avancer(&rec, secs).await.unwrap();
        let debut_apres = ts(db, "select min(starts_at) from weeks where index = 1").await;
        assert_eq!(debut_avant.duration_since(debut_apres), SignedDuration::from_secs(secs));
        assert!(debut_apres < now && now.duration_since(debut_apres) <= SignedDuration::from_secs(61));
        assert_eq!(pseudo_avant.duration_since(ts(db, pseudo_sql).await), SignedDuration::from_secs(secs));
        assert!(r::secondes_jusqu_a_semaine(&rec, DivisionKind::Division, 1, now).await.is_err(), "semaine déjà commencée");
        assert_eq!(r::lister_matchs(&rec).await.unwrap().len(), 12);

        let now = Timestamp::now();
        let m1 = match_d1(db, 1, mine, true).await;
        slots::propose_slot(db, m1, me, now + SignedDuration::from_hours(2), now, splat_db::bot_events::Origin::Site)
            .await
            .unwrap();
        // Un agent libre capitaine à côté du propriétaire : aucune commande n'agit pour cette équipe.
        sqlx::query("update roster_entries set is_captain = true where season_team_id = $1")
            .bind(mine)
            .execute(db)
            .await
            .unwrap();
        let refuse = |action: &str, r: anyhow::Result<()>| {
            let e = r.expect_err(action).to_string();
            assert!(e.contains("compte réel"), "{action} : {e}");
        };
        let moi = Some("Équipe du proprio");
        refuse("proposer-creneau", r::proposer_creneau(&rec, m1, 30, moi, now).await);
        r::accepter_creneau(&rec, m1, now).await.unwrap();
        assert_eq!(statut(db, m1).await, MatchStatus::Scheduled);
        refuse("saisir-score", r::saisir_score(&rec, m1, "2-4", moi, now).await);
        r::saisir_score(&rec, m1, "2-4", None, now).await.unwrap();
        assert_eq!(statut(db, m1).await, MatchStatus::AwaitingValidation);
        refuse("confirmer-score", r::confirmer_score(&rec, m1, now).await);
        splat_db::scores::confirm_score(db, m1, me, now).await.unwrap();
        assert_eq!(statut(db, m1).await, MatchStatus::Validated);

        let f1 = match_d1(db, 1, mine, false).await;
        r::jouer(&rec, f1, "4-3", now).await.unwrap();
        assert_eq!(statut(db, f1).await, MatchStatus::Validated);
        assert!(r::jouer(&rec, m1, "4-0", now).await.unwrap_err().to_string().contains("compte réel"));

        // Semaine 2 (pick/ban) : match entre fictifs joué jusqu'au bout ; report du propriétaire accepté par le fictif.
        let secs = r::secondes_jusqu_a_semaine(&rec, DivisionKind::Division, 2, now).await.unwrap();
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
        refuse("accepter-creneau", r::accepter_creneau(&rec, m2, now).await);
        let adverse: Uuid = sqlx::query_scalar(
            "select re.user_id from roster_entries re join matches m on re.season_team_id in (m.team_a_id, m.team_b_id)
             where m.id = $1 and re.season_team_id <> $2 and re.is_captain",
        )
        .bind(m2)
        .bind(mine)
        .fetch_one(db)
        .await
        .unwrap();
        let p = postponements::request_postponement(db, m2, adverse, now).await.unwrap();
        refuse("accepter-report", r::accepter_report(&rec, m2).await);
        sqlx::query("delete from postponements where id = $1").bind(p).execute(db).await.unwrap();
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
        let config = PlayoffConfig { teams: 4, format: PlayoffFormat::Single };
        playoffs::set_division_playoffs(db, divs[0], Some(config)).await.unwrap();
        let lundi = |db: &PgPool| {
            let db = db.clone();
            async move { sqlx::query_scalar::<_, String>("select first_monday::text from seasons").fetch_one(&db).await.unwrap() }
        };
        let lundi_initial = lundi(db).await;
        // Classement sans égalité : l'équipe la plus haute dans `d1` gagne.
        let rang = |nom: &str| d1.iter().position(|n| *n == nom).unwrap();
        for index in 1..=3 {
            let secs = r::secondes_jusqu_a_semaine(&rec, DivisionKind::Division, index, Timestamp::now()).await.unwrap();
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

        assert_eq!(playoffs::start_playoffs(db, divs[0], Timestamp::now()).await.unwrap(), (2, 2));
        let semaine = |kind: &'static str| async move {
            sqlx::query_as::<_, (jiff_sqlx::Timestamp, jiff_sqlx::Timestamp)>(
                "select w.starts_at, w.ends_at from weeks w join divisions d on d.id = w.division_id
                 where d.season_id = $1 and d.rank = 1 and w.kind = $2::week_kind order by w.index limit 1",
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

/// Pré-saison complète pour une seule personne : le propriétaire (joué ici par les services du site) contre les équipes
/// fictives, `avancer` par semaines entières, durée modifiée, second seeding et passage à la saison régulière.
#[tokio::test]
async fn pre_saison_complete() {
    avec_base_recette(|db| async move {
        let db = &db;
        let t0 = Timestamp::now();
        let rec = r::amorcer(db, &r::Amorce { premier_lundi: None, pre_saison: Some(3), ..amorce() }, t0).await.unwrap();
        let season: Uuid = sqlx::query_scalar("select id from seasons").fetch_one(db).await.unwrap();
        assert_eq!(compte(db, "select count(*) from divisions").await, 0);
        assert_eq!(compte(db, "select (first_monday - preseason_first_monday)::bigint from seasons").await, 21);
        let me = standings::upsert_discord_user(db, "123456789012345678", "proprio").await.unwrap();
        players::declare_in_game_name(db, me, "Proprio#1234", t0).await.unwrap();
        let mine = teams::create_team_for_season(db, season, "Mon équipe", me, None, t0).await.unwrap().season_team_id;
        let (token, _) = teams::create_invite(db, mine, me, t0).await.unwrap();
        for p in ["Libre1#0081", "Libre2#0082", "Libre3#0083"] {
            r::rejoindre(&rec, &token, p, t0).await.unwrap();
        }
        // Un agent libre capitaine ne permet pas à l'outil d'agir pour l'équipe du propriétaire.
        sqlx::query("update roster_entries set is_captain = true where season_team_id = $1")
            .bind(mine)
            .execute(db)
            .await
            .unwrap();

        let e = r::secondes_jusqu_a_semaine(&rec, DivisionKind::Preseason, 1, t0).await.unwrap_err().to_string();
        assert!(e.contains("créez les semaines"), "{e}");
        preseason::create_preseason(db, season).await.unwrap();
        for i in 1..=3 {
            set_season_week_config(db, season, DivisionKind::Preseason, i, &imposed()).await.unwrap();
        }
        let order: Vec<Uuid> = sqlx::query_scalar("select id from season_teams order by id").fetch_all(db).await.unwrap();
        seeding::save_first_seeding(db, season, &order, &[4, 4], None).await.unwrap();
        assert!(r::defier(&rec, "Fictifs Delta", "Mon équipe", t0).await.is_err(), "pré-saison pas commencée");

        let entrer = async |index| {
            let secs = r::secondes_jusqu_a_semaine(&rec, DivisionKind::Preseason, index, Timestamp::now()).await.unwrap();
            assert_eq!(secs % (7 * 86_400), 0);
            r::avancer(&rec, secs).await.unwrap();
            let ici =
                "select count(*) from weeks where kind = 'preseason' and index = $1 and now() between starts_at and ends_at";
            let n: i64 = sqlx::query_scalar(ici).bind(index).fetch_one(db).await.unwrap();
            assert_eq!(n, 1, "en semaine {index}");
        };
        let publier = async |index| {
            let now = Timestamp::now();
            preseason::generate_due_draft(db, season, index, now).await.unwrap().unwrap();
            assert!(preseason::publish_week(db, season, index, now).await.unwrap());
        };
        let proposes = async |index: i32| -> Vec<(Uuid, bool)> {
            sqlx::query_as(
                "select m.id, $2 in (m.team_a_id, m.team_b_id) from matches m join weeks w on w.id = m.week_id
                 where w.kind = 'preseason' and w.index = $1 and m.preseason_origin = 'proposed'",
            )
            .bind(index)
            .bind(mine)
            .fetch_all(db)
            .await
            .unwrap()
        };

        entrer(1).await;
        preseason::generate_due_draft(db, season, 1, Timestamp::now()).await.unwrap().unwrap();
        assert!(r::lister_matchs(&rec).await.unwrap().is_empty(), "un brouillon n'est pas listé");
        preseason::publish_week(db, season, 1, Timestamp::now()).await.unwrap();
        assert_eq!(r::lister_matchs(&rec).await.unwrap().len(), 4);
        for (m, a_moi) in proposes(1).await {
            let now = Timestamp::now();
            if a_moi {
                r::proposer_creneau(&rec, m, 1, None, now).await.unwrap();
                let slot = slots::match_slots(db, m).await.unwrap()[0].id;
                slots::accept_slot(db, slot, me, now, splat_db::bot_events::Origin::Site).await.unwrap();
                r::saisir_score(&rec, m, "4-1", None, now).await.unwrap();
                splat_db::scores::confirm_score(db, m, me, now).await.unwrap();
            } else {
                r::jouer(&rec, m, "4-2", now).await.unwrap();
            }
            assert_eq!(statut(db, m).await, MatchStatus::Validated);
        }

        // Match libre : refus, délai de 24 h, défi dans l'autre sens accepté, puis revanche.
        let now = Timestamp::now();
        let delta: Uuid = sqlx::query_scalar(
            "select st.id from season_teams st join teams t on t.id = st.team_id where t.name = 'Fictifs Delta'",
        )
        .fetch_one(db)
        .await
        .unwrap();
        challenges::create_challenge(db, mine, delta, me, now).await.unwrap();
        assert_eq!(r::repondre_defi(&rec, "Fictifs Delta", None, false, now).await.unwrap(), None);
        assert!(challenges::create_challenge(db, mine, delta, me, now).await.unwrap_err().to_string().contains("a refusé"));
        let e = r::defier(&rec, "Mon équipe", "Fictifs Delta", now).await.unwrap_err().to_string();
        assert!(e.contains("compte réel"), "{e}");
        r::defier(&rec, "fictifs delta", "mon équipe", now).await.unwrap();
        let recu: Uuid =
            sqlx::query_scalar("select id from preseason_challenges where status = 'pending'").fetch_one(db).await.unwrap();
        let e = r::repondre_defi(&rec, "Mon équipe", None, true, now).await.unwrap_err().to_string();
        assert!(e.contains("compte réel"), "{e}");
        challenges::accept_challenge(db, recu, me, now).await.unwrap();
        r::defier(&rec, "Fictifs Echo", "Fictifs Delta", now).await.unwrap();
        r::defier(&rec, "Fictifs Golf", "Fictifs Delta", now).await.unwrap();
        let e = r::repondre_defi(&rec, "Fictifs Delta", None, true, now).await.unwrap_err().to_string();
        assert!(e.contains("précisez --adversaire"), "{e}");
        let libre = r::repondre_defi(&rec, "Fictifs Delta", Some("Fictifs Echo"), true, now).await.unwrap().unwrap();
        r::jouer(&rec, libre, "3-4", now).await.unwrap();
        assert_eq!(statut(db, libre).await, MatchStatus::Validated);

        // Durée ramenée à 2 semaines puis remise à 3 : les semaines publiées ne bougent pas.
        entrer(2).await;
        assert!(r::desalignees(&rec).await.unwrap().is_empty());
        publier(2).await;
        let debuts = "select max(starts_at) from weeks where kind = 'preseason' and index <= 2";
        let avant = ts(db, debuts).await;
        for rounds in [2, 3, 2] {
            let c = preseason::preseason_config(db, season).await.unwrap().unwrap();
            let c = preseason::PreseasonConfig { rounds, ..c };
            preseason::set_preseason_config(db, season, Some(&c), false, Timestamp::now()).await.unwrap();
        }
        // À l'heure près, si un changement d'heure tombe dans la fenêtre du test.
        assert!(ts(db, debuts).await.duration_since(avant).abs() <= SignedDuration::from_hours(1));
        for (m, _) in proposes(2).await.into_iter().filter(|m| !m.1) {
            r::jouer(&rec, m, "4-0", Timestamp::now()).await.unwrap();
        }

        // Second seeding, calendrier et saison régulière.
        let c = second_seeding::seeding_comparison(db, season).await.unwrap();
        assert!(c.teams.iter().all(|t| t.ineligible.is_none()));
        let order: Vec<Uuid> = c.teams.iter().map(|t| t.season_team_id).collect();
        second_seeding::validate_second_seeding(db, season, &order, &[4, 4], None, Timestamp::now()).await.unwrap();
        for d in sqlx::query_scalar::<_, Uuid>("select id from divisions where kind = 'division'").fetch_all(db).await.unwrap() {
            season::generate_division_schedule(db, d).await.unwrap();
        }
        admin::set_season_status(db, season, SeasonStatus::Running).await.unwrap();
        let secs = r::secondes_jusqu_a_semaine(&rec, DivisionKind::Division, 1, Timestamp::now()).await.unwrap();
        r::avancer(&rec, secs).await.unwrap();
        // Échéance : le match du propriétaire en semaine 2 et son match libre n'ont pas été joués.
        for m in postponements::preseason_matches_past_deadline(db, Timestamp::now()).await.unwrap() {
            postponements::apply_deadline(db, m, Timestamp::now()).await.unwrap();
        }
        assert_eq!(compte(db, "select count(*) from matches where status = 'not_played'").await, 2);
        assert!(r::lister_matchs(&rec).await.unwrap().len() >= 12);
    })
    .await;
}

/// Base amorcée sans pré-saison, saison déjà en cours : une nouvelle saison avec pré-saison s'ajoute sans rien perdre.
#[tokio::test]
async fn nouvelle_saison_sur_une_base_deja_amorcee() {
    avec_base_recette(|db| async move {
        let db = &db;
        let Saison { rec, .. } = preparer(db, ["Équipe du proprio", "Fictifs Alpha", "Fictifs Bravo", "Fictifs Charlie"]).await;
        let secs = r::secondes_jusqu_a_semaine(&rec, DivisionKind::Division, 1, Timestamp::now()).await.unwrap();
        r::avancer(&rec, secs).await.unwrap();
        let (nom, equipes) = r::nouvelle_saison(&rec, 2, Timestamp::now()).await.unwrap();
        assert_eq!((nom.as_str(), equipes.len()), ("Saison de recette 2", 7), "{equipes:?}");
        assert_eq!(compte(db, "select count(*) from matches").await, 12, "l'ancienne saison est intacte");
        assert_eq!(
            compte(db, "select count(*) from roster_entries re join seasons s on s.id = re.season_id where s.name like '% 2'")
                .await,
            30
        );
        let season: Uuid = sqlx::query_scalar("select id from seasons where name like '% 2'").fetch_one(db).await.unwrap();
        preseason::create_preseason(db, season).await.unwrap();
        let secs = r::secondes_jusqu_a_semaine(&rec, DivisionKind::Preseason, 1, Timestamp::now()).await.unwrap();
        r::avancer(&rec, secs).await.unwrap();
        r::defier(&rec, "Fictifs Alpha", "Fictifs Bravo", Timestamp::now()).await.unwrap();
        r::repondre_defi(&rec, "Fictifs Bravo", None, true, Timestamp::now()).await.unwrap().unwrap();
    })
    .await;
}

/// Tournoi à 7 équipes (nombre impair) joué par l'outil pendant qu'une saison est en cours : inscription, exemption, tours
/// qui s'attendent, pick/ban à partir des demi-finales, clôture. La saison n'est pas touchée.
#[tokio::test]
async fn tournoi_complet_pendant_une_saison() {
    avec_base_recette(|db| async move {
        let db = &db;
        let Saison { rec, season: saison, .. } =
            preparer(db, ["Équipe du proprio", "Fictifs Alpha", "Fictifs Bravo", "Fictifs Charlie"]).await;
        let now = Timestamp::now();
        assert!(r::inscrire_tournoi(&rec, None, now).await.unwrap_err().to_string().contains("aucun tournoi"));

        // Ce que le propriétaire fait sur le site.
        let ligue: Uuid = sqlx::query_scalar("select id from leagues").fetch_one(db).await.unwrap();
        let debut = now + SignedDuration::from_mins(30);
        let t = tournament::create_tournament(db, ligue, "Coupe de recette", debut).await.unwrap().id;
        admin::set_season_status(db, t, SeasonStatus::Registration).await.unwrap();
        let (nom, equipes) = r::inscrire_tournoi(&rec, Some(5), now).await.unwrap();
        assert_eq!((nom.as_str(), equipes.len()), ("Coupe de recette", 5));
        let (_, suite) = r::inscrire_tournoi(&rec, None, now).await.unwrap();
        assert_eq!(suite, ["Fictifs Foxtrot", "Fictifs Golf"], "les équipes déjà inscrites sont ignorées");
        let plan = tournament::tournament_setup(db, t, now).await.unwrap().unwrap();
        let ordre: Vec<Uuid> = plan.teams.iter().map(|e| e.season_team_id).collect();
        let reglages = tournament::TournamentSettings {
            starts_at: debut,
            format: PlayoffFormat::Single,
            pickban_from: Some(PickbanFrom::Semis),
        };
        tournament::save_tournament_setup(db, t, reglages, &ordre).await.unwrap();
        assert_eq!(tournament::start_tournament(db, t, now).await.unwrap(), (3, 3), "7 équipes : 3 matchs, 1 exemptée");

        // Le temps avance pour le tournoi comme pour le reste ; `--semaine` ignore ses tours.
        r::avancer(&rec, 3600).await.unwrap();
        let commence: i64 = sqlx::query_scalar("select count(*) from weeks w join divisions d on d.id = w.division_id where d.season_id = $1 and w.starts_at < now()")
            .bind(t)
            .fetch_one(db)
            .await
            .unwrap();
        assert_eq!(commence, 3);
        let tour = async || -> Vec<(Uuid, String)> {
            sqlx::query_as(
                "select m.id, w.map_mode::text from matches m join weeks w on w.id = m.week_id join divisions d on d.id = m.division_id
                 where d.season_id = $1 and m.status = 'scheduled' order by m.playoff_position",
            )
            .bind(t)
            .fetch_all(db)
            .await
            .unwrap()
        };
        for (matchs, mode) in [(3, "imposed"), (2, "pickban"), (1, "pickban")] {
            let a_jouer = tour().await;
            assert_eq!(a_jouer.len(), matchs);
            let listes = r::lister_matchs(&rec).await.unwrap();
            for (i, (m, mode_du_match)) in a_jouer.iter().enumerate() {
                assert_eq!(mode_du_match, mode);
                assert!(listes.iter().any(|l| l.contains("Tournoi/") && l.contains(&m.to_string())), "{listes:?}");
                r::jouer(&rec, *m, "4-2", Timestamp::now()).await.unwrap();
                assert_eq!(statut(db, *m).await, MatchStatus::Validated);
                playoffs::advance_playoffs(db, plan.division_id).await.unwrap();
                if i + 1 < matchs {
                    assert_eq!(tour().await.len(), matchs - i - 1, "le tour suivant attend la fin de celui-ci");
                }
            }
        }
        assert!(tour().await.is_empty());
        closing::finish_season(db, t, Timestamp::now()).await.unwrap();
        let restants: i64 = sqlx::query_scalar(
            "select count(*) from matches m join divisions d on d.id = m.division_id where d.season_id = $1 and m.status = 'unscheduled'",
        )
        .bind(saison)
        .fetch_one(db)
        .await
        .unwrap();
        assert_eq!(restants, 12, "la saison en cours est intacte");
    })
    .await;
}
