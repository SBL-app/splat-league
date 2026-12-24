//! Classement publié d'une saison passée : repris tel quel, jamais recalculé.
mod common;

use common::Seed;
use splat_db::standings::{HistoricalLine, division_standings};
use sqlx::PgPool;

#[sqlx::test]
async fn classement_publie_prioritaire_sur_le_calcul(db: PgPool) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "finished", "2022-11-07").await;
    let div = s.division(season, 1).await;
    let week = s.week(div, 1, "regular").await;
    let (a, _) = s.team_with_players(season, "Alpha", Some(div), 0).await;
    let (b, _) = s.team_with_players(season, "Beta", Some(div), 0).await;
    s.played_match(div, week, a, b, "regular", "", Some("B")).await;
    let ranks = async || {
        let st = division_standings(&s.db, div).await.unwrap().unwrap();
        st.rows.into_iter().map(|l| (l.team_name, l.row.rank, l.row.points, l.row.game_diff, l.historical)).collect::<Vec<_>>()
    };
    let put = async |st, points: i32| {
        sqlx::query(
            "insert into historical_standings (season_team_id, organization_id, rank, played, wins, draws, losses, forfeits,
                                               points, games_won, games_lost)
             values ($1, $2, 1, 1, 0, 1, 0, 0, $3, 2, 3)",
        )
        .bind(st)
        .bind(s.org)
        .bind(points)
        .execute(&s.db)
        .await
        .unwrap();
    };
    let computed = vec![("Alpha".to_string(), 1, 3, 4, None), ("Beta".to_string(), 2, 0, -4, None)];
    assert_eq!(ranks().await, computed);
    // Classement incomplet : aucune équipe ne doit disparaître, on garde le calcul.
    put(b, 1).await;
    assert_eq!(ranks().await, computed);
    put(a, 1).await;
    let h = Some(HistoricalLine { draws: 1, forfeits: 0 });
    assert_eq!(ranks().await, vec![("Alpha".to_string(), 1, 1, -1, h), ("Beta".to_string(), 1, 1, -1, h)]);
}
