//! Corrections du staff : matchs historiques (#46) et tableau des playoffs.
mod common;

use common::Seed;
use splat_core::{Game, Mode, Side};
use splat_db::Error;
use splat_db::scores::{Outcome, staff_set_result};
use splat_db::standings::division_standings;
use sqlx::PgPool;
use uuid::Uuid;

fn games(winner: Side) -> Outcome {
    Outcome::Games((1..=4).map(|number| Game { number, mode: Mode::SZ, stage: "scorch-gorge".into(), winner }).collect())
}

async fn status(s: &Seed, m: Uuid) -> String {
    sqlx::query_scalar("select status::text from matches where id = $1").bind(m).fetch_one(&s.db).await.unwrap()
}

#[sqlx::test]
async fn correction_d_un_match_historique(db: PgPool) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "running", "2027-01-04").await;
    let div = s.division(season, 1).await;
    let week = s.week(div, 1, "regular").await;
    let (a, _) = s.team_with_players(season, "A", Some(div), 0).await;
    let (b, _) = s.team_with_players(season, "B", Some(div), 0).await;
    let staff = s.user("staff").await;
    let now = "2027-01-06T21:00:00Z".parse().unwrap();
    for outcome in [games(Side::B), Outcome::Forfeit(Side::A)] {
        let m = s.played_match(div, week, a, b, "regular", "", None).await;
        sqlx::query("update matches set historical_score_a = 4, historical_score_b = 1 where id = $1")
            .bind(m)
            .execute(&s.db)
            .await
            .unwrap();
        staff_set_result(&s.db, m, staff, outcome, None, now).await.unwrap();
        let hist: (Option<i32>, Option<i32>) =
            sqlx::query_as("select historical_score_a, historical_score_b from matches where id = $1")
                .bind(m)
                .fetch_one(&s.db)
                .await
                .unwrap();
        assert_eq!(hist, (None, None));
        assert!(division_standings(&s.db, div).await.unwrap().is_some(), "classement calculable");
    }
}

#[sqlx::test]
async fn litige_sans_resolution_refuse_par_le_service(db: PgPool) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "running", "2027-01-04").await;
    let div = s.division(season, 1).await;
    let week = s.week(div, 1, "regular").await;
    let (a, _) = s.team_with_players(season, "A", Some(div), 0).await;
    let (b, _) = s.team_with_players(season, "B", Some(div), 0).await;
    let staff = s.user("staff").await;
    let m = s.played_match(div, week, a, b, "regular", "AAAA", None).await;
    sqlx::query("update matches set status = 'disputed' where id = $1").bind(m).execute(&s.db).await.unwrap();
    let now = "2027-01-06T21:00:00Z".parse().unwrap();
    for r in [None, Some("  ")] {
        assert!(matches!(staff_set_result(&s.db, m, staff, games(Side::B), r, now).await, Err(Error::EmptyReason)));
    }
    assert_eq!(status(&s, m).await, "disputed");
    staff_set_result(&s.db, m, staff, games(Side::B), Some("ok"), now).await.unwrap();
    assert_eq!(status(&s, m).await, "validated");
}

#[sqlx::test]
async fn playoffs_vainqueur_fige_une_fois_le_tour_suivant_cree(db: PgPool) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "running", "2027-01-04").await;
    let div = s.division(season, 1).await;
    let week = s.week(div, 1, "playoff").await;
    let (a, _) = s.team_with_players(season, "A", Some(div), 0).await;
    let (b, _) = s.team_with_players(season, "B", Some(div), 0).await;
    let staff = s.user("staff").await;
    let now = "2027-01-06T21:00:00Z".parse().unwrap();
    let semi = s.played_match(div, week, a, b, "playoff", "AAAA", None).await;
    // Pas de tour suivant : le vainqueur peut changer.
    staff_set_result(&s.db, semi, staff, games(Side::B), None, now).await.unwrap();
    sqlx::query(
        "insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id, kind, status, playoff_round, playoff_position)
         values ($1, $2, $3, $3, $4, $5, 'playoff', 'unscheduled', 2, 0)",
    )
    .bind(s.org)
    .bind(div)
    .bind(week)
    .bind(a)
    .bind(b)
    .execute(&s.db)
    .await
    .unwrap();
    // Tour suivant créé : même vainqueur accepté, autre vainqueur ou forfait inverse refusé.
    staff_set_result(&s.db, semi, staff, games(Side::B), None, now).await.unwrap();
    for outcome in [games(Side::A), Outcome::Forfeit(Side::B)] {
        assert!(matches!(staff_set_result(&s.db, semi, staff, outcome, None, now).await, Err(Error::InvalidTransition(_))));
    }
    staff_set_result(&s.db, semi, staff, Outcome::Forfeit(Side::A), None, now).await.unwrap();
    assert_eq!(status(&s, semi).await, "forfeit");
}
