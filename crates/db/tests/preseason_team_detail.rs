//! Panneau de détail d'équipe de la pré-saison (#189, #6 US 20 à 23).
mod common;

use common::Seed;
use splat_db::Error;
use splat_db::preseason::{create_preseason, preseason_standings};
use splat_db::preseason_placement::*;
use sqlx::PgPool;
use uuid::Uuid;

async fn week(s: &Seed, container: Uuid, round: i32) -> Uuid {
    sqlx::query_scalar("select id from weeks where division_id = $1 and index = $2")
        .bind(container)
        .bind(round)
        .fetch_one(&s.db)
        .await
        .unwrap()
}

/// Inscrit l'équipe durable `team` à `season` avec 4 joueurs. Renvoie l'inscription.
async fn register(s: &Seed, season: Uuid, team: Uuid, division: Option<Uuid>, prefix: &str) -> Uuid {
    let st = s.season_team(season, team, division).await;
    for i in 0..4 {
        let u = s.user(&format!("{prefix}{i}")).await;
        s.roster(season, st, u, i == 0).await;
    }
    st
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn joue_non_joue_bye_et_saison_precedente(db: PgPool) {
    let s = Seed::new(db).await;
    let (ta, tb, tc) = (s.team("A").await, s.team("B").await, s.team("C").await);

    // Saison précédente terminée : A bat B en D1 ; C n'y était pas.
    let s0 = s.season("S0", "finished", "2026-01-05").await;
    let d1 = s.division(s0, 1).await;
    let (a0, b0) = (register(&s, s0, ta, Some(d1), "a0").await, register(&s, s0, tb, Some(d1), "b0").await);
    let w0 = s.week(d1, 1, "regular").await;
    s.played_match(d1, w0, a0, b0, "regular", "AAAA", None).await;

    let season = s.season("S1", "registration", "2027-02-01").await;
    sqlx::query("update seasons set preseason_rounds = 3, preseason_first_monday = '2027-01-04' where id = $1")
        .bind(season)
        .execute(&s.db)
        .await
        .unwrap();
    let (a, b, c) = (
        register(&s, season, ta, None, "a").await,
        register(&s, season, tb, None, "b").await,
        register(&s, season, tc, None, "c").await,
    );
    let container = create_preseason(&s.db, season).await.unwrap().division_id;

    // R1 : A bat B 4-1, C exempté. R2 : C - A non joué. R3 : A exemptée.
    let w1 = week(&s, container, 1).await;
    s.played_match(container, w1, a, b, "preseason", "ABAAA", None).await;
    for round in 1..=3 {
        s.publish(week(&s, container, round).await).await;
    }
    for (round, team) in [(1, c), (3, a)] {
        sqlx::query("insert into preseason_byes (organization_id, week_id, season_team_id) values ($1, $2, $3)")
            .bind(s.org)
            .bind(week(&s, container, round).await)
            .bind(team)
            .execute(&s.db)
            .await
            .unwrap();
    }
    sqlx::query(
        "insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id, kind, status)
         values ($1, $2, $3, $3, $4, $5, 'preseason', 'unscheduled')",
    )
    .bind(s.org)
    .bind(container)
    .bind(week(&s, container, 2).await)
    .bind(c)
    .bind(a)
    .execute(&s.db)
    .await
    .unwrap();

    let standings = preseason_standings(&s.db, season).await.unwrap();
    let rank = |t: Uuid| standings.iter().find(|r| r.team_id == t).map(|r| r.rank);

    let d = preseason_team_detail(&s.db, season, a).await.unwrap();
    assert_eq!(d.team_name, "A");
    assert_eq!(d.standing.as_ref(), standings.iter().find(|r| r.team_id == a));
    let st = d.standing.unwrap();
    assert_eq!((st.wins, st.losses, st.game_diff), (2, 0, 7));
    assert_eq!(d.previous, Some(PreviousPlacement { division_name: "D1".into(), division_rank: 1, rank: 1 }));
    assert_eq!(d.roster.len(), 4);

    let rounds: Vec<_> = d.matches.iter().map(|m| (m.round, m.status)).collect();
    assert_eq!(
        rounds,
        vec![(1, PreseasonMatchStatus::Played), (2, PreseasonMatchStatus::NotPlayed), (3, PreseasonMatchStatus::Bye)]
    );
    let r1 = &d.matches[0];
    assert_eq!(r1.score, Some((4, 1)));
    let opp = r1.opponent.as_ref().unwrap();
    assert_eq!((opp.season_team_id, opp.team_name.as_str(), opp.swiss_rank), (b, "B", rank(b)));
    assert_eq!(opp.previous, Some(PreviousPlacement { division_name: "D1".into(), division_rank: 1, rank: 2 }));
    assert_eq!(
        r1.games.iter().map(|g| (g.number, g.won)).collect::<Vec<_>>(),
        [(1, true), (2, false), (3, true), (4, true), (5, true)]
    );
    assert_eq!(r1.games[0].stage, "scorch-gorge");
    // A est l'équipe B du match : score et manches restent de son point de vue.
    let r2 = &d.matches[1];
    assert_eq!((r2.score, r2.games.len()), (None, 0));
    let opp = r2.opponent.as_ref().unwrap();
    assert_eq!((opp.season_team_id, opp.swiss_rank, opp.previous.clone()), (c, rank(c), None));
    assert!(d.matches[2].opponent.is_none());

    // Vue de B : score inversé.
    let d = preseason_team_detail(&s.db, season, b).await.unwrap();
    assert_eq!(d.matches[0].score, Some((1, 4)));
    assert!(!d.matches[0].games[0].won);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn sans_saison_precedente(db: PgPool) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "registration", "2027-02-01").await;
    sqlx::query("update seasons set preseason_rounds = 1, preseason_first_monday = '2027-01-04' where id = $1")
        .bind(season)
        .execute(&s.db)
        .await
        .unwrap();
    let a = s.team_with_players(season, "A", None, 4).await.0;
    create_preseason(&s.db, season).await.unwrap();
    let d = preseason_team_detail(&s.db, season, a).await.unwrap();
    assert!(d.previous.is_none());
    assert!(d.matches.is_empty());
    assert_eq!(d.standing.map(|r| r.rank), Some(1));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn equipe_hors_saison(db: PgPool) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "registration", "2027-02-01").await;
    let other = s.season("S2", "registration", "2027-06-07").await;
    let foreign = s.team_with_players(other, "X", None, 4).await.0;
    for t in [foreign, Uuid::new_v4()] {
        assert!(matches!(preseason_team_detail(&s.db, season, t).await, Err(Error::UnknownSeasonTeam(id)) if id == t));
    }
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn forfait_et_saison_precedente_la_plus_recente(db: PgPool) {
    let s = Seed::new(db).await;
    let (ta, tb) = (s.team("A").await, s.team("B").await);

    // Deux saisons terminées : A est en D2 dans la plus ancienne, en D1 dans la plus récente. Une saison terminée
    // après la saison courante est ignorée.
    for (name, monday, rank) in [("S-2", "2025-01-06", 2), ("S-1", "2026-01-05", 1), ("S+1", "2028-01-03", 3)] {
        let old = s.season(name, "finished", monday).await;
        let d = s.division(old, rank).await;
        register(&s, old, ta, Some(d), &format!("{name}a")).await;
    }

    let season = s.season("S1", "registration", "2027-02-01").await;
    sqlx::query("update seasons set preseason_rounds = 1, preseason_first_monday = '2027-01-04' where id = $1")
        .bind(season)
        .execute(&s.db)
        .await
        .unwrap();
    let (a, b) = (register(&s, season, ta, None, "a").await, register(&s, season, tb, None, "b").await);
    let container = create_preseason(&s.db, season).await.unwrap().division_id;
    // B perd par forfait contre A.
    s.played_match(container, week(&s, container, 1).await, b, a, "preseason", "", Some("A")).await;

    let d = preseason_team_detail(&s.db, season, a).await.unwrap();
    assert_eq!(d.previous, Some(PreviousPlacement { division_name: "D1".into(), division_rank: 1, rank: 1 }));
    let m = &d.matches[0];
    assert_eq!(m.status, PreseasonMatchStatus::Played);
    assert!(m.score.is_some_and(|(me, them)| me > them));
    assert!(m.games.is_empty());
    let st = d.standing.unwrap();
    assert_eq!((st.played, st.wins), (1, 1));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn pre_saison_absente(db: PgPool) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "registration", "2027-02-01").await;
    let a = s.team_with_players(season, "A", None, 4).await.0;
    assert!(matches!(preseason_team_detail(&s.db, season, a).await, Err(Error::PreseasonMissing)));
}
