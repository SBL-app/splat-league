//! Phase « pré-saison » du filtre des statistiques (#23).
mod common;

use common::Seed;
use splat_db::stats::*;
use sqlx::PgPool;
use uuid::Uuid;

#[sqlx::test]
async fn phase_preseason(db: PgPool) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "running", "2027-02-01").await;
    let div = s.division(season, 1).await;
    let container: Uuid = sqlx::query_scalar(
        "insert into divisions (organization_id, season_id, kind, rank, name) values ($1, $2, 'preseason', 0, 'Pré-saison') returning id",
    )
    .bind(s.org)
    .bind(season)
    .fetch_one(&s.db)
    .await
    .unwrap();
    let (week, pre_week) = (s.week(div, 1, "regular").await, s.week(container, 1, "preseason").await);
    let (alpha, _) = s.team_with_players(season, "Alpha", Some(div), 0).await;
    let (beta, _) = s.team_with_players(season, "Beta", Some(div), 0).await;
    s.played_match(div, week, alpha, beta, "regular", "AA", None).await;
    s.played_match(div, week, alpha, beta, "playoff", "AAA", None).await;
    s.played_match(container, pre_week, alpha, beta, "preseason", "AAAA", None).await;
    // Non joué : même avec des manches en base, il n'est compté dans aucune phase.
    let np = s.played_match(container, pre_week, alpha, beta, "preseason", "AAAAA", None).await;
    sqlx::query("update matches set status = 'not_played' where id = $1").bind(np).execute(&s.db).await.unwrap();

    let team: Uuid =
        sqlx::query_scalar("select team_id from season_teams where id = $1").bind(alpha).fetch_one(&s.db).await.unwrap();
    let played = |phase| {
        let db = s.db.clone();
        let scope = StatsScope { organization_id: s.org, season_id: None, phase };
        async move { team_stats(&db, scope, team).await.unwrap().overall.played }
    };
    assert_eq!(played(Some(Phase::Preseason)).await, 4);
    assert_eq!(played(Some(Phase::Regular)).await, 2, "la pré-saison n'est jamais de la saison régulière");
    assert_eq!(played(Some(Phase::Playoff)).await, 3);
    assert_eq!(played(None).await, 9, "toutes phases, pré-saison comprise");
}
