//! Tâche d'avancement des playoffs (#201) : le tour suivant est créé quel que soit le chemin de validation.
#[path = "../../db/tests/common/mod.rs"]
mod common;

use common::{Seed, at};
use splat_bot::jobs::{JobCtx, registry, run_tick};
use splat_db::playoffs::{advance_playoffs, set_division_playoffs, start_playoffs};
use uuid::Uuid;

/// Pendant la première semaine de playoffs (semaines régulières du 2027-01-04, playoffs à partir de l'index 5).
const NOW: &str = "2027-02-02T12:00:00Z";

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
    set_division_playoffs(&s.db, div, Some(4)).await.unwrap();
    start_playoffs(&s.db, div).await.unwrap();
    let semis = sqlx::query_as("select id, team_a_id, team_b_id from matches where kind = 'playoff' order by playoff_position")
        .fetch_all(&s.db)
        .await
        .unwrap();
    (div, teams, semis)
}

async fn tick(s: &Seed) {
    let failed = run_tick(&registry(), &JobCtx { db: s.db.clone(), http: None, now: at(NOW) }).await;
    assert!(failed.is_empty(), "tâches en échec : {failed:?}");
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
