//! Schéma de la pré-saison (#20) : conteneur, configuration, forçage, byes.
mod common;

use common::Seed;
use sqlx::PgPool;
use uuid::Uuid;

async fn ok(db: &PgPool, sql: &'static str, bind: &[Uuid]) -> bool {
    let mut q = sqlx::query(sql);
    for b in bind {
        q = q.bind(b);
    }
    q.execute(db).await.is_ok()
}

async fn container(s: &Seed, season: Uuid, kind: &str, rank: i32, playoff: Option<i32>) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        "insert into divisions (organization_id, season_id, kind, rank, name, playoff_teams)
         values ($1, $2, $3::division_kind, $4, 'X', $5) returning id",
    )
    .bind(s.org)
    .bind(season)
    .bind(kind)
    .bind(rank)
    .bind(playoff)
    .fetch_one(&s.db)
    .await
}

#[sqlx::test]
async fn conteneur_de_preseason(db: PgPool) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "draft", "2027-02-01").await;
    container(&s, season, "preseason", 0, None).await.unwrap();
    assert!(container(&s, season, "preseason", 0, None).await.is_err(), "une seule pré-saison par saison");
    assert!(container(&s, season, "preseason", 1, None).await.is_err());
    assert!(container(&s, season, "division", 0, None).await.is_err());
    container(&s, season, "division", 1, None).await.unwrap();
    let other = s.season("S2", "draft", "2027-02-01").await;
    assert!(container(&s, other, "preseason", 0, Some(4)).await.is_err(), "pas de playoffs en pré-saison");
}

#[sqlx::test]
async fn semaine_et_match_de_preseason(db: PgPool) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "draft", "2027-02-01").await;
    let c = container(&s, season, "preseason", 0, None).await.unwrap();
    let w = s.week(c, 1, "preseason").await;
    let (a, b) = (s.season_team(season, s.team("A").await, None).await, s.season_team(season, s.team("B").await, None).await);
    let sql = "insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id, kind, status)
               values ($1, $2, $3, $3, $4, $5, 'preseason', 'not_played')";
    sqlx::query(sql).bind(s.org).bind(c).bind(w).bind(a).bind(b).execute(&s.db).await.unwrap();
}

#[sqlx::test]
async fn configuration_de_saison(db: PgPool) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "draft", "2027-02-01").await;
    // Fragments constants de test : pas d'injection possible.
    let set = |set: &'static str| {
        let db = s.db.clone();
        async move {
            sqlx::query(sqlx::AssertSqlSafe(format!("update seasons set {set} where id = $1")))
                .bind(season)
                .execute(&db)
                .await
                .is_ok()
        }
    };
    assert!(set("preseason_rounds = 3, preseason_first_monday = '2027-01-04'").await);
    assert!(!set("preseason_first_monday = null").await, "rondes sans date");
    assert!(!set("preseason_first_monday = '2027-02-01'").await, "pas avant la saison régulière");
    assert!(!set("preseason_min_matches = 4").await);
    assert!(set("preseason_min_matches = 2, preseason_required = true").await);
    assert!(!set("preseason_rounds = 0").await);
    assert!(!set("preseason_rounds = null, preseason_first_monday = null").await, "required sans rondes");
    assert!(
        set("preseason_required = false, preseason_min_matches = null, preseason_rounds = null, preseason_first_monday = null")
            .await
    );
}

#[sqlx::test]
async fn forcage_et_byes(db: PgPool) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "draft", "2027-02-01").await;
    let c = container(&s, season, "preseason", 0, None).await.unwrap();
    let (w1, w2) = (s.week(c, 1, "preseason").await, s.week(c, 2, "preseason").await);
    let st = s.season_team(season, s.team("A").await, None).await;
    let user = s.user("staff").await;
    assert!(!ok(&s.db, "update season_teams set preseason_forced = true where id = $1", &[st]).await);
    assert!(
        ok(&s.db, "update season_teams set preseason_forced = true, preseason_forced_at = now(), preseason_forced_by = $2 where id = $1", &[st, user])
            .await
    );
    let bye = "insert into preseason_byes (organization_id, week_id, season_team_id) values ((select organization_id from weeks where id = $1), $1, $2)";
    assert!(ok(&s.db, bye, &[w1, st]).await);
    assert!(!ok(&s.db, bye, &[w2, st]).await, "un seul bye par équipe");
}
