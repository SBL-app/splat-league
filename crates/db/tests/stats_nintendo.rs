mod common;

use common::Seed;
use splat_db::crypto::decrypt_token;
use splat_db::nintendo::*;
use splat_db::stats::*;
use sqlx::PgPool;
use uuid::Uuid;

async fn pickban(s: &Seed, m: Uuid, actions: &[(i32, &str, &str, Option<&str>, bool)]) {
    for (game, kind, side, stage, timed_out) in actions {
        sqlx::query(
            "insert into pickban_actions (organization_id, match_id, game_number, kind, side, stage, timed_out)
             values ($1, $2, $3, $4::pickban_kind, $5, $6, $7)",
        )
        .bind(s.org)
        .bind(m)
        .bind(game)
        .bind(kind)
        .bind(side)
        .bind(stage)
        .bind(timed_out)
        .execute(&s.db)
        .await
        .unwrap();
    }
}

fn keyed(v: &[Keyed]) -> Vec<(&str, i64, i64)> {
    v.iter().map(|k| (k.key.as_str(), k.rate.played, k.rate.won)).collect()
}

#[sqlx::test]
async fn stats_equipe_et_division(db: PgPool) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "running", "2027-01-04").await;
    let div = s.division(season, 1).await;
    let week = s.week(div, 1, "regular").await;
    let (alpha, _) = s.team_with_players(season, "Alpha", Some(div), 0).await;
    let (beta, _) = s.team_with_players(season, "Beta", Some(div), 0).await;
    let (gamma, _) = s.team_with_players(season, "Gamma", Some(div), 0).await;
    let m1 = s.played_match(div, week, alpha, beta, "regular", "", None).await;
    for (n, mode, stage, w) in
        [(0, "TW", "makomart", "A"), (1, "SZ", "wahoo-world", "A"), (2, "SZ", "makomart", "B"), (3, "RM", "wahoo-world", "A")]
    {
        s.game(m1, n, mode, stage, w).await;
    }
    let m2 = s.played_match(div, week, gamma, alpha, "regular", "", None).await;
    s.game(m2, 1, "SZ", "wahoo-world", "B").await;
    s.played_match(div, week, alpha, gamma, "regular", "", Some("B")).await;
    pickban(
        &s,
        m1,
        &[
            (1, "ban", "B", Some("makomart"), false),
            (1, "pick", "A", Some("wahoo-world"), false),
            (2, "ban", "A", None, true),
            (3, "pick", "A", Some("makomart"), true),
        ],
    )
    .await;
    pickban(&s, m2, &[(1, "ban", "A", Some("umami-ruins"), false), (1, "pick", "B", Some("wahoo-world"), false)]).await;

    let team_id: Uuid =
        sqlx::query_scalar("select team_id from season_teams where id = $1").bind(alpha).fetch_one(&s.db).await.unwrap();
    let scope = StatsScope { organization_id: s.org, season_id: None, phase: None };
    let st = team_stats(&s.db, scope, team_id).await.unwrap();
    assert_eq!(st.overall, WinRate { played: 5, won: 4 });
    assert_eq!(keyed(&st.by_mode), [("SZ", 3, 2), ("RM", 1, 1), ("TW", 1, 1)]);
    assert_eq!(keyed(&st.by_stage), [("wahoo-world", 3, 3), ("makomart", 2, 1)]);
    assert_eq!(st.picks, [StageCount { stage: "wahoo-world".into(), count: 2 }]);
    assert!(st.bans.is_empty());

    let playoff = StatsScope { phase: Some(Phase::Playoff), ..scope };
    assert_eq!(team_stats(&s.db, playoff, team_id).await.unwrap().overall, WinRate::default());
    let other_season = StatsScope { season_id: Some(Uuid::nil()), ..scope };
    assert_eq!(team_stats(&s.db, other_season, team_id).await.unwrap().overall, WinRate::default());

    let meta = division_stats(&s.db, scope, Some(div)).await.unwrap();
    let got: Vec<_> = meta.iter().map(|m| (m.stage.as_str(), m.played, m.picked, m.banned)).collect();
    assert_eq!(got, [("wahoo-world", 3, 2, 0), ("makomart", 2, 0, 1), ("umami-ruins", 0, 0, 1)]);
}

#[sqlx::test]
async fn stats_joueur(db: PgPool) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "running", "2027-01-04").await;
    let div = s.division(season, 1).await;
    let week = s.week(div, 1, "regular").await;
    let (a, pa) = s.team_with_players(season, "A", Some(div), 1).await;
    let (b, _) = s.team_with_players(season, "B", Some(div), 1).await;
    let m = s.played_match(div, week, a, b, "regular", "ABAAA", None).await;
    let scope = StatsScope { organization_id: s.org, season_id: Some(season), phase: None };
    let empty = player_stats(&s.db, scope, pa[0]).await.unwrap();
    assert_eq!((empty.known_games, empty.team_games, empty.overall.played), (0, 5, 0));
    for n in [1, 2] {
        sqlx::query(
            "insert into game_players (organization_id, match_id, game_number, side, user_id) values ($1, $2, $3, 'A', $4)",
        )
        .bind(s.org)
        .bind(m)
        .bind(n)
        .bind(pa[0])
        .execute(&s.db)
        .await
        .unwrap();
    }
    let st = player_stats(&s.db, scope, pa[0]).await.unwrap();
    assert_eq!((st.known_games, st.team_games), (2, 5));
    assert_eq!(st.overall, WinRate { played: 2, won: 1 });
}

#[sqlx::test]
async fn liaison_nintendo(db: PgPool) {
    let s = Seed::new(db).await;
    let key = [9u8; 32];
    let season = s.season("S1", "running", "2027-01-04").await;
    let (st, users) = s.team_with_players(season, "A", None, 2).await;
    link_nintendo(&s.db, &key, users[0], "secret-1").await.unwrap();
    let stored: String = sqlx::query_scalar("select session_token from nintendo_links").fetch_one(&s.db).await.unwrap();
    assert!(!stored.contains("secret-1"));
    link_nintendo(&s.db, &key, users[0], "secret-2").await.unwrap();
    let stored: String = sqlx::query_scalar("select session_token from nintendo_links").fetch_one(&s.db).await.unwrap();
    assert_eq!(decrypt_token(&key, &stored).unwrap(), "secret-2");
    assert_eq!(season_team_links(&s.db, st).await.unwrap().iter().filter(|(_, l)| *l).count(), 1);

    assert!(check_import_requirement(&mut s.db.acquire().await.unwrap(), st).await.unwrap());
    sqlx::query("update organizations set import_required = true").execute(&s.db).await.unwrap();
    assert!(check_import_requirement(&mut s.db.acquire().await.unwrap(), st).await.unwrap());
    assert_eq!(unlink_nintendo(&s.db, users[0]).await.unwrap(), [st]);
    assert!(!check_import_requirement(&mut s.db.acquire().await.unwrap(), st).await.unwrap());
    let expected = [("team.no_nintendo_link".to_string(), serde_json::json!({ "season_team_id": st }))];
    assert_eq!(s.events().await, expected);
    // Second déliage : rien à supprimer, pas de nouvelle alerte.
    assert_eq!(unlink_nintendo(&s.db, users[0]).await.unwrap(), [st]);
    assert_eq!(s.events().await.len(), 1);
}

/// Pendant les inscriptions (donc la pré-saison), le déliage alerte aussi ; pas pour une saison finie ou en brouillon.
#[sqlx::test]
async fn deliage_pendant_les_inscriptions(db: PgPool) {
    let s = Seed::new(db).await;
    sqlx::query("update organizations set import_required = true").execute(&s.db).await.unwrap();
    let season = s.season("S1", "registration", "2027-02-01").await;
    let (st, users) = s.team_with_players(season, "A", None, 2).await;
    for status in ["draft", "finished", "registration"] {
        s.set_status(season, status).await;
        link_nintendo(&s.db, &[9u8; 32], users[0], "t").await.unwrap();
        let expected = if status == "registration" { vec![st] } else { vec![] };
        assert_eq!(unlink_nintendo(&s.db, users[0]).await.unwrap(), expected, "{status}");
    }
    assert_eq!(s.events().await, [("team.no_nintendo_link".to_string(), serde_json::json!({ "season_team_id": st }))]);
}

#[sqlx::test]
async fn equipe_sans_joueur_lie_enfilee_dans_la_transaction(db: PgPool) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "running", "2027-01-04").await;
    let (st, _) = s.team_with_players(season, "A", None, 2).await;
    let (linked, b) = s.team_with_players(season, "B", None, 1).await;
    link_nintendo(&s.db, &[9u8; 32], b[0], "t").await.unwrap();

    // Import facultatif : une équipe sans joueur lié est normale, pas d'alerte.
    let mut tx = s.db.begin().await.unwrap();
    assert!(enqueue_teams_without_link(&mut tx, &[st, linked]).await.unwrap().is_empty());
    tx.commit().await.unwrap();
    assert!(s.events().await.is_empty());

    sqlx::query("update organizations set import_required = true").execute(&s.db).await.unwrap();
    let mut tx = s.db.begin().await.unwrap();
    assert_eq!(enqueue_teams_without_link(&mut tx, &[st, linked]).await.unwrap(), [st]);
    tx.rollback().await.unwrap();
    assert!(s.events().await.is_empty());

    let mut tx = s.db.begin().await.unwrap();
    enqueue_teams_without_link(&mut tx, &[st, linked]).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(s.events().await, [("team.no_nintendo_link".to_string(), serde_json::json!({ "season_team_id": st }))]);
}

#[sqlx::test]
async fn nouvelle_liaison_met_a_jour_le_consentement(db: PgPool) {
    let s = Seed::new(db).await;
    let u = s.user("u").await;
    let key = [9u8; 32];
    link_nintendo(&s.db, &key, u, "t1").await.unwrap();
    sqlx::query("update nintendo_links set created_at = '2020-01-01T00:00:00Z'").execute(&s.db).await.unwrap();
    link_nintendo(&s.db, &key, u, "t2").await.unwrap();
    let recent: bool = sqlx::query_scalar("select created_at > '2026-01-01T00:00:00Z' from nintendo_links where user_id = $1")
        .bind(u)
        .fetch_one(&s.db)
        .await
        .unwrap();
    assert!(recent, "created_at trace le dernier consentement");
}
