//! Lecture de la copie sur un Postgres réel : la base jetable de `#[sqlx::test]` sert d'ancienne base.
use splat_legacy_import::check::analyze;
use splat_legacy_import::legacy::read::{begin_read_only, read_snapshot};
use sqlx::{PgPool, Row};

async fn legacy(pool: &PgPool) {
    sqlx::raw_sql(include_str!("legacy-schema.sql")).execute(pool).await.unwrap();
}

#[sqlx::test(migrations = false)]
async fn lecture_de_l_instantane(pool: PgPool) {
    legacy(&pool).await;
    let mut conn = pool.acquire().await.unwrap();
    let s = read_snapshot(&mut conn).await.unwrap();
    assert_eq!((s.seasons.len(), s.divisions.len(), s.teams.len(), s.games.len()), (3, 5, 10, 15));
    assert_eq!((s.users.len(), s.members.len(), s.registrations.len(), s.statuses.len()), (12, 14, 3, 4));
    assert_eq!(s.team_stat_ties, [0, 1, 0]);
    assert_eq!(s.seasons[2].start_date, None);
    assert_eq!(s.seasons[1].start_date, Some("2024-06-04".parse().unwrap()));
    let g4 = &s.games[3];
    assert!((g4.is_forfeit, g4.forfeit_team, g4.score1, g4.score2) == (true, Some(2), Some(4), Some(0)));
    // Tables facultatives : comptées si présentes, « absente » sinon.
    assert_eq!(s.absent_tables, ["push_subscription"]);
    assert_eq!((s.rows_read["match_report"], s.rows_read["match_result"], s.rows_read["game_result"]), (3, 5, 3));
    assert_eq!((s.reports.len(), s.contests.len(), s.proposals.len()), (3, 5, 6));
    assert_eq!((s.rows_read["transfer"], s.rows_read["player"], s.rows_read["match_proposal"]), (2, 3, 6));
    assert_eq!(s.rows_read["game"], 15);
    // La transaction de lecture est terminée.
    sqlx::query("CREATE TABLE apres (x int)").execute(&mut *conn).await.unwrap();
}

#[sqlx::test(migrations = false)]
async fn constats_sur_le_jeu_synthetique(pool: PgPool) {
    legacy(&pool).await;
    let s = read_snapshot(&mut pool.acquire().await.unwrap()).await.unwrap();
    let a = analyze(&s, None);
    let keys: Vec<_> = a.findings.iter().map(|f| f.key.as_str()).collect();
    let expected = [
        "division:3",
        "division:4",
        "division:5",
        "match:11",
        "match:12",
        "match:13",
        "match:14",
        "match:3",
        "match:5",
        "match:6",
        "match:7",
        "match:8",
        "match:9",
        "roster-size:3:1",
        "roster-size:3:2",
        "roster:1:1",
        "roster:1:2",
        "season-team:10:2",
        "season-team:3:1",
        "season-team:3:2",
        "season:3",
        "team-case:8",
        "team-near:4-5",
        "team:7",
    ];
    assert_eq!(keys, expected);
    assert_eq!((a.merged_groups, a.absorbed_teams), (1, 1));
    assert_eq!(a.normalized.team_names[&1], "alpha squids"); // la variante de la saison B (plus récente)
}

#[sqlx::test(migrations = false)]
async fn la_lecture_est_en_lecture_seule(pool: PgPool) {
    legacy(&pool).await;
    let mut conn = pool.acquire().await.unwrap();
    begin_read_only(&mut conn).await.unwrap();
    for sql in ["INSERT INTO season (name) VALUES ('x')", "DELETE FROM game", "CREATE TABLE t (x int)"] {
        let e = sqlx::query(sql).execute(&mut *conn).await.expect_err(sql);
        assert_eq!(e.as_database_error().and_then(|d| d.code()).as_deref(), Some("25006"), "{sql}");
        sqlx::query("ROLLBACK").execute(&mut *conn).await.unwrap();
        begin_read_only(&mut conn).await.unwrap();
    }
    sqlx::query("ROLLBACK").execute(&mut *conn).await.unwrap();
    let n: i64 = sqlx::query("SELECT count(*) FROM season").fetch_one(&mut *conn).await.unwrap().get(0);
    assert_eq!(n, 3);
}

#[sqlx::test(migrations = false)]
async fn table_obligatoire_absente(pool: PgPool) {
    legacy(&pool).await;
    sqlx::query("DROP TABLE team_stat").execute(&pool).await.unwrap();
    let e = read_snapshot(&mut pool.acquire().await.unwrap()).await.unwrap_err().to_string();
    assert!(e.contains("team_stat"), "{e}");
}
