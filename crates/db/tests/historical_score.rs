//! Score historique d'un match sans manches (#49).
mod common;

use common::Seed;
use splat_db::match_scores::{division_matches, scores};
use splat_db::stats::*;
use sqlx::PgPool;
use uuid::Uuid;

async fn set_historical(s: &Seed, m: Uuid, a: Option<i32>, b: Option<i32>) -> sqlx::Result<()> {
    sqlx::query("update matches set historical_score_a = $2, historical_score_b = $3 where id = $1")
        .bind(m)
        .bind(a)
        .bind(b)
        .execute(&s.db)
        .await
        .map(|_| ())
}

async fn setup(s: &Seed) -> (Uuid, Uuid, Uuid, Uuid, Uuid) {
    let season = s.season("S1", "running", "2027-01-04").await;
    let div = s.division(season, 1).await;
    let week = s.week(div, 1, "regular").await;
    let (a, _) = s.team_with_players(season, "Alpha", Some(div), 0).await;
    let (b, _) = s.team_with_players(season, "Beta", Some(div), 0).await;
    (season, div, week, a, b)
}

#[sqlx::test]
async fn contraintes(db: PgPool) {
    let s = Seed::new(db).await;
    let (_, div, week, a, b) = setup(&s).await;
    let m = s.played_match(div, week, a, b, "regular", "", None).await;
    assert!(set_historical(&s, m, Some(2), Some(2)).await.is_err(), "pas de nul");
    assert!(set_historical(&s, m, Some(4), None).await.is_err(), "paire incomplète");
    assert!(set_historical(&s, m, Some(-1), Some(2)).await.is_err(), "score négatif");
    set_historical(&s, m, Some(4), Some(2)).await.unwrap();
    let f = s.played_match(div, week, a, b, "regular", "", Some("B")).await;
    assert!(set_historical(&s, f, Some(4), Some(2)).await.is_err(), "forfait avec historique");
}

#[sqlx::test]
async fn scores_historique(db: PgPool) {
    let s = Seed::new(db).await;
    let (_, div, week, a, b) = setup(&s).await;
    let m = s.played_match(div, week, a, b, "regular", "", None).await;
    set_historical(&s, m, Some(3), Some(2)).await.unwrap();
    let mut conn = s.db.acquire().await.unwrap();
    let ms = division_matches(&mut conn, div).await.unwrap();
    let got = scores(&mut conn, &ms).await.unwrap();
    assert_eq!((got[&m].a, got[&m].b), (3, 2));
    drop(conn);
    s.game(m, 1, "SZ", "scorch-gorge", "A").await;
    let mut conn = s.db.acquire().await.unwrap();
    let ms = division_matches(&mut conn, div).await.unwrap();
    assert!(scores(&mut conn, &ms).await.is_err(), "historique + manches");
}

#[sqlx::test]
async fn stats_ignorent_les_historiques(db: PgPool) {
    let s = Seed::new(db).await;
    let (_, div, week, a, b) = setup(&s).await;
    let m = s.played_match(div, week, a, b, "regular", "", None).await;
    set_historical(&s, m, Some(4), Some(1)).await.unwrap();
    let team_id: Uuid =
        sqlx::query_scalar("select team_id from season_teams where id = $1").bind(a).fetch_one(&s.db).await.unwrap();
    let scope = StatsScope { organization_id: s.org, season_id: None, phase: None };
    assert_eq!(team_stats(&s.db, scope, team_id).await.unwrap().overall, WinRate { played: 0, won: 0 });
}
