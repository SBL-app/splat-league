//! Tâche d'avancement des playoffs (#201) : le tour suivant est créé quel que soit le chemin de validation.
#[path = "../../db/tests/common/mod.rs"]
mod common;

use common::{Seed, at};
use splat_bot::jobs::{JobCtx, registry, run_tick};
use splat_core::Side;
use splat_core::playoffs::{PlayoffConfig, PlayoffFormat};
use splat_db::playoffs::{advance_playoffs, divisions_in_playoffs, set_division_playoffs, start_playoffs};
use splat_db::scores::{Outcome, staff_set_result};
use uuid::Uuid;

/// Pendant la première semaine de playoffs (semaines régulières du 2027-01-04, playoffs à partir de l'index 5).
const NOW: &str = "2027-02-02T12:00:00Z";
const CONFIG: PlayoffConfig = PlayoffConfig { teams: 4, format: PlayoffFormat::Single };

/// Division de 4 équipes (un capitaine chacune), saison régulière jouée, demi-finales créées.
/// Renvoie (division, capitaines par season_team, demi-finales (id, team_a, team_b)).
async fn setup(s: &Seed) -> (Uuid, Vec<(Uuid, Uuid)>, Vec<(Uuid, Uuid, Uuid)>) {
    let season = s.season("S1", "running", "2027-01-04").await;
    let div = s.division(season, 1).await;
    let mut teams = vec![];
    for name in ["T1", "T2", "T3", "T4"] {
        let (st, users) = s.team_with_players(season, name, Some(div), 1).await;
        teams.push((st, users[0]));
    }
    for i in 1..=4 {
        s.week(div, i, if i == 4 { "catchup" } else { "regular" }).await;
    }
    let week: Uuid = sqlx::query_scalar("select id from weeks where index = 1").fetch_one(&s.db).await.unwrap();
    for i in 0..4 {
        for j in i + 1..4 {
            s.played_match(div, week, teams[i].0, teams[j].0, "regular", "AAAA", None).await;
        }
    }
    set_division_playoffs(&s.db, div, Some(CONFIG)).await.unwrap();
    start_playoffs(&s.db, div, at("2027-01-30T12:00:00Z")).await.unwrap();
    let semis = sqlx::query_as("select id, team_a_id, team_b_id from matches where kind = 'playoff' order by playoff_position")
        .fetch_all(&s.db)
        .await
        .unwrap();
    (div, teams, semis)
}

async fn tick(s: &Seed) {
    tick_at(s, NOW).await
}

async fn tick_at(s: &Seed, now: &str) {
    let failed = run_tick(&registry(), &JobCtx { db: s.db.clone(), http: None, now: at(now) }).await;
    assert!(failed.is_empty(), "tâches en échec : {failed:?}");
}

/// Match de playoff gagné 4-0 par `winner` (« A » ou « B »).
async fn win(s: &Seed, m: Uuid, winner: &str) {
    sqlx::query("update matches set status = 'validated' where id = $1").bind(m).execute(&s.db).await.unwrap();
    for n in 1..=4 {
        s.game(m, n, "SZ", "scorch-gorge", winner).await;
    }
}

async fn rounds(s: &Seed) -> Vec<(i32, i64)> {
    sqlx::query_as("select playoff_round, count(*) from matches where kind = 'playoff' group by playoff_round order by 1")
        .fetch_all(&s.db)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn tour_suivant_cree_par_la_tache_apres_une_confirmation_adverse(db: sqlx::PgPool) {
    let s = Seed::new(db).await;
    let (div, teams, semis) = setup(&s).await;
    let captain = |st: Uuid| teams.iter().find(|t| t.0 == st).unwrap().1;

    // Première demi-finale validée, la seconde pas encore jouée : rien à créer.
    let (m1, ..) = semis[0];
    sqlx::query("update matches set status = 'validated' where id = $1").bind(m1).execute(&s.db).await.unwrap();
    for n in 1..=4 {
        s.game(m1, n, "SZ", "scorch-gorge", "A").await;
    }
    tick(&s).await;
    assert_eq!(rounds(&s).await, [(1, 2)], "tour courant incomplet");

    // Seconde demi-finale : score saisi par A, confirmé par le capitaine de B.
    let (m2, a, b) = semis[1];
    sqlx::query("update matches set status = 'awaiting_validation', reported_by = $2 where id = $1")
        .bind(m2)
        .bind(captain(a))
        .execute(&s.db)
        .await
        .unwrap();
    for n in 1..=4 {
        s.game(m2, n, "SZ", "scorch-gorge", "B").await;
    }
    splat_db::scores::confirm_score(&s.db, m2, captain(b), at(NOW)).await.unwrap();
    tick(&s).await;
    assert_eq!(rounds(&s).await, [(1, 2), (2, 1)]);
    tick(&s).await;
    assert_eq!(rounds(&s).await, [(1, 2), (2, 1)], "second passage sans effet");
    // Appel du staff après la tâche : sans doublon.
    assert_eq!(advance_playoffs(&s.db, div).await.unwrap(), 0);
}

/// Staff et tâche en même temps : pendant qu'un appel crée la finale (transaction ouverte, division verrouillée),
/// le second attend puis voit la finale et ne fait rien, au lieu d'échouer sur la contrainte d'unicité.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn appel_concurrent_attend_et_ne_cree_rien(db: sqlx::PgPool) {
    let s = Seed::new(db).await;
    let (div, _, semis) = setup(&s).await;
    for (m, ..) in &semis {
        sqlx::query("update matches set status = 'validated' where id = $1").bind(m).execute(&s.db).await.unwrap();
        for n in 1..=4 {
            s.game(*m, n, "SZ", "scorch-gorge", "A").await;
        }
    }
    let mut first = s.db.begin().await.unwrap();
    sqlx::query("select id from divisions where id = $1 for update").bind(div).execute(&mut *first).await.unwrap();
    sqlx::query(
        "insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id, kind,
                              playoff_round, playoff_position)
         select organization_id, division_id, week_id, week_id, team_a_id, team_b_id, 'playoff', 2, 0 from matches where id = $1",
    )
    .bind(semis[0].0)
    .execute(&mut *first)
    .await
    .unwrap();
    let db = s.db.clone();
    let second = tokio::spawn(async move { advance_playoffs(&db, div).await });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    first.commit().await.unwrap();
    assert_eq!(second.await.unwrap().unwrap(), 0);
    assert_eq!(rounds(&s).await, [(1, 2), (2, 1)]);
}

/// Correction du staff pendant qu'un avancement crée la finale à partir de l'ancien vainqueur : elle attend le verrou
/// de division, voit la finale et refuse d'inverser le vainqueur (tableau incohérent sinon).
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn correction_concurrente_d_un_avancement_refusee(db: sqlx::PgPool) {
    let s = Seed::new(db).await;
    let (div, _, semis) = setup(&s).await;
    for (m, ..) in &semis {
        win(&s, *m, "A").await;
    }
    let staff = s.user("staff").await;
    let mut advancing = s.db.begin().await.unwrap();
    sqlx::query("select id from divisions where id = $1 for no key update").bind(div).execute(&mut *advancing).await.unwrap();
    sqlx::query(
        "insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id, kind,
                              playoff_round, playoff_position)
         select organization_id, division_id, week_id, week_id, team_a_id, team_b_id, 'playoff', 2, 0 from matches where id = $1",
    )
    .bind(semis[0].0)
    .execute(&mut *advancing)
    .await
    .unwrap();
    let (db, m) = (s.db.clone(), semis[0].0);
    let correction = tokio::spawn(async move { staff_set_result(&db, m, staff, Outcome::Forfeit(Side::A), None, at(NOW)).await });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    advancing.commit().await.unwrap();
    let r = correction.await.unwrap();
    assert!(matches!(r, Err(splat_db::Error::InvalidTransition(_))), "{r:?}");
    let status: String =
        sqlx::query_scalar("select status::text from matches where id = $1").bind(m).fetch_one(&s.db).await.unwrap();
    assert_eq!(status, "validated", "vainqueur inchangé");
}

/// Finale décidée : plus de tour, et la division sort de la liste des playoffs en cours.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn finale_decidee_aucun_tour_3(db: sqlx::PgPool) {
    let s = Seed::new(db).await;
    let (div, _, semis) = setup(&s).await;
    for (m, ..) in &semis {
        win(&s, *m, "A").await;
    }
    assert_eq!(divisions_in_playoffs(&s.db).await.unwrap(), [div]);
    tick(&s).await;
    let final_: Uuid = sqlx::query_scalar("select id from matches where playoff_round = 2").fetch_one(&s.db).await.unwrap();
    assert!(divisions_in_playoffs(&s.db).await.unwrap().is_empty(), "finale créée : plus rien à avancer");
    win(&s, final_, "B").await;
    tick(&s).await;
    assert_eq!(advance_playoffs(&s.db, div).await.unwrap(), 0);
    assert_eq!(rounds(&s).await, [(1, 2), (2, 1)]);
}

/// Échéance d'une demi-finale non jouée : pas de forfait automatique en playoffs (SPEC §8), décision du staff. Le
/// forfait que le staff prononce ensuite fait avancer le tableau au passage suivant de la tâche.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn avancement_apres_l_echeance(db: sqlx::PgPool) {
    let s = Seed::new(db).await;
    let (_, _, semis) = setup(&s).await;
    win(&s, semis[0].0, "A").await;
    // Fin de la semaine de la demi-finale + 1 min.
    let after: String = sqlx::query_scalar(
        r#"select to_char((w.ends_at + interval '1 minute') at time zone 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS"Z"')
           from weeks w join matches m on m.week_id = w.id where m.id = $1"#,
    )
    .bind(semis[1].0)
    .fetch_one(&s.db)
    .await
    .unwrap();
    tick_at(&s, &after).await;
    let status: String =
        sqlx::query_scalar("select status::text from matches where id = $1").bind(semis[1].0).fetch_one(&s.db).await.unwrap();
    assert_eq!(status, "staff_decision");
    assert_eq!(rounds(&s).await, [(1, 2)]);

    // Forfait du staff, sans l'appel de la file du staff : la tâche crée la finale.
    let staff = s.user("staff").await;
    staff_set_result(&s.db, semis[1].0, staff, Outcome::Forfeit(Side::B), None, at(&after)).await.unwrap();
    tick_at(&s, &after).await;
    assert_eq!(rounds(&s).await, [(1, 2), (2, 1)]);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn saison_terminee_exclue(db: sqlx::PgPool) {
    let s = Seed::new(db).await;
    let (div, ..) = setup(&s).await;
    assert_eq!(divisions_in_playoffs(&s.db).await.unwrap(), [div]);
    let season: Uuid =
        sqlx::query_scalar("select season_id from divisions where id = $1").bind(div).fetch_one(&s.db).await.unwrap();
    s.set_status(season, "finished").await;
    assert!(divisions_in_playoffs(&s.db).await.unwrap().is_empty());
}
