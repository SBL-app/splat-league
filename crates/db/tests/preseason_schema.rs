//! Schéma de la pré-saison : conteneur, configuration, forçage, byes (#20) ; seeding, brouillons, origine des matchs,
//! défis (#222).
mod common;

use common::Seed;
use splat_db::{ChallengeStatus, MatchIntent, MatchOrigin};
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
    // Insertion du code des rondes suisses : ni origine ni intention.
    let sql = "select count(*) from matches where preseason_origin is null and preseason_intent is null";
    assert_eq!(s.count(sql).await, 1);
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
    assert!(!ok(&s.db, bye, &[w1, st]).await, "un seul repos par semaine");
    assert!(ok(&s.db, bye, &[w2, st]).await, "second repos permis (0019)");
}

/// Erreur PostgreSQL attendue : le nom de la contrainte violée.
fn violated<T: std::fmt::Debug>(r: Result<T, sqlx::Error>) -> String {
    r.unwrap_err().as_database_error().unwrap().constraint().unwrap().to_string()
}

#[sqlx::test]
async fn places_du_premier_seeding(db: PgPool) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "draft", "2027-02-01").await;
    let mut t = vec![];
    for (i, name) in ["A", "B", "C", "D"].into_iter().enumerate() {
        let st = s.season_team(season, s.team(name).await, None).await;
        // D : en retard, pas encore placée.
        if i < 3 {
            seed(&s.db, st, i as i32 + 1).await.unwrap();
        }
        t.push(st);
    }
    const UNIQUE: &str = "season_teams_season_id_preseason_seed_unique";
    assert_eq!(violated(seed(&s.db, t[3], 1).await), UNIQUE);
    assert_eq!(violated(seed(&s.db, t[3], 0).await), "season_teams_preseason_seed");
    // Même place dans une autre saison.
    let other = s.season("S2", "draft", "2027-02-01").await;
    seed(&s.db, s.season_team(other, s.team("E").await, None).await, 1).await.unwrap();

    // Équipe en retard insérée à la 2e place : décalage en une instruction.
    let mut tx = s.db.begin().await.unwrap();
    sqlx::query("update season_teams set preseason_seed = preseason_seed + 1 where season_id = $1 and preseason_seed >= 2")
        .bind(season)
        .execute(&mut *tx)
        .await
        .unwrap();
    seed(&mut *tx, t[3], 2).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(seeds(&s.db, season).await, [t[0], t[3], t[1], t[2]]);

    // Échange équipe par équipe : unicité repoussée au commit.
    let mut tx = s.db.begin().await.unwrap();
    sqlx::query("set constraints season_teams_season_id_preseason_seed_unique deferred").execute(&mut *tx).await.unwrap();
    seed(&mut *tx, t[0], 2).await.unwrap();
    seed(&mut *tx, t[3], 1).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(seeds(&s.db, season).await, [t[3], t[0], t[1], t[2]]);

    // Un doublon laissé en place fait échouer le commit.
    let mut tx = s.db.begin().await.unwrap();
    sqlx::query("set constraints season_teams_season_id_preseason_seed_unique deferred").execute(&mut *tx).await.unwrap();
    seed(&mut *tx, t[0], 1).await.unwrap();
    assert_eq!(violated(tx.commit().await), UNIQUE);
}

async fn seed(db: impl sqlx::PgExecutor<'_>, season_team: Uuid, place: i32) -> Result<(), sqlx::Error> {
    sqlx::query("update season_teams set preseason_seed = $2 where id = $1").bind(season_team).bind(place).execute(db).await?;
    Ok(())
}

async fn seeds(db: &PgPool, season: Uuid) -> Vec<Uuid> {
    sqlx::query_scalar("select id from season_teams where season_id = $1 order by preseason_seed")
        .bind(season)
        .fetch_all(db)
        .await
        .unwrap()
}

#[sqlx::test]
async fn divisions_provisoires_et_gel(db: PgPool) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "draft", "2027-02-01").await;
    let freeze = "update seasons set preseason_seeding_frozen_at = now() where id = $1";
    assert!(!ok(&s.db, freeze, &[season]).await, "gel sans divisions provisoires");
    let sizes = |v: Vec<Option<i32>>| {
        let db = s.db.clone();
        async move {
            let q = sqlx::query("update seasons set preseason_division_sizes = $2 where id = $1").bind(season).bind(v);
            q.execute(&db).await
        }
    };
    for bad in [vec![], vec![Some(5), Some(0)], vec![Some(-1)], vec![Some(5), None]] {
        assert_eq!(violated(sizes(bad).await), "seasons_preseason_division_sizes");
    }
    sizes(vec![Some(1)]).await.unwrap();
    sizes(vec![Some(5), Some(7), Some(4)]).await.unwrap();
    assert!(ok(&s.db, freeze, &[season]).await);
    let clear = sqlx::query("update seasons set preseason_division_sizes = null where id = $1").bind(season);
    assert_eq!(violated(clear.execute(&s.db).await), "seasons_preseason_seeding_frozen");
}

#[sqlx::test]
async fn brouillon_et_cartes_imposees(db: PgPool) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "draft", "2027-02-01").await;
    let c = container(&s, season, "preseason", 0, None).await.unwrap();
    let pre = s.week(c, 1, "preseason").await;
    let regular = s.week(s.division(season, 1).await, 1, "regular").await;
    assert_eq!(s.count("select count(*) from weeks where published_at is null").await, 2, "brouillon par défaut");
    let publish = "update weeks set published_at = now() where id = $1";
    assert!(ok(&s.db, publish, &[pre]).await);
    assert!(!ok(&s.db, publish, &[regular]).await, "publication réservée à la pré-saison");
    let pickban = "update weeks set map_mode = 'pickban' where id = $1";
    assert!(!ok(&s.db, pickban, &[pre]).await, "pas de pick/ban en pré-saison");
    assert!(ok(&s.db, pickban, &[regular]).await);
}

#[sqlx::test]
async fn origine_et_intention(db: PgPool) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "draft", "2027-02-01").await;
    let c = container(&s, season, "preseason", 0, None).await.unwrap();
    let w = s.week(c, 1, "preseason").await;
    let (a, b) = (s.season_team(season, s.team("A").await, None).await, s.season_team(season, s.team("B").await, None).await);
    let insert = |kind: &'static str, origin: Option<MatchOrigin>, intent: Option<MatchIntent>| {
        let (db, org) = (s.db.clone(), s.org);
        async move {
            sqlx::query_as::<_, (Option<MatchOrigin>, Option<MatchIntent>)>(
                "insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id, kind,
                                      preseason_origin, preseason_intent)
                 values ($1, $2, $3, $3, $4, $5, $6::match_kind, $7, $8) returning preseason_origin, preseason_intent",
            )
            .bind(org)
            .bind(c)
            .bind(w)
            .bind(a)
            .bind(b)
            .bind(kind)
            .bind(origin)
            .bind(intent)
            .fetch_one(&db)
            .await
        }
    };
    use MatchIntent::*;
    use MatchOrigin::*;
    for (origin, intent) in
        [(None, None), (Some(Free), None), (Some(Proposed), Some(ConfirmLevel)), (Some(Proposed), Some(TestLimit))]
    {
        assert_eq!(insert("preseason", origin, intent).await.unwrap(), (origin, intent));
    }
    for (origin, intent) in [(None, Some(TestLimit)), (Some(Free), Some(TestLimit)), (Some(Proposed), None)] {
        assert_eq!(violated(insert("preseason", origin, intent).await), "matches_preseason_intent");
    }
    assert_eq!(violated(insert("regular", Some(Free), None).await), "matches_preseason_origin");
}

#[sqlx::test]
async fn defis_de_match_libre(db: PgPool) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "draft", "2027-02-01").await;
    let user = s.user("cap").await;
    let mut t = vec![];
    for name in ["A", "B", "C"] {
        t.push(s.season_team(season, s.team(name).await, None).await);
    }
    let challenge = |from: Uuid, to: Uuid| {
        let (db, org) = (s.db.clone(), s.org);
        async move {
            sqlx::query_scalar::<_, Uuid>(
                "insert into preseason_challenges (organization_id, challenger_id, challenged_id, created_by)
                 values ($1, $2, $3, $4) returning id",
            )
            .bind(org)
            .bind(from)
            .bind(to)
            .bind(user)
            .fetch_one(&db)
            .await
        }
    };
    assert_eq!(violated(challenge(t[0], t[0]).await), "preseason_challenges_distinct_teams");
    let mut pending = challenge(t[0], t[1]).await.unwrap();
    challenge(t[0], t[2]).await.unwrap();
    let decide = "update preseason_challenges set status = $2, decided_at = now() where id = $1";
    for status in [ChallengeStatus::Accepted, ChallengeStatus::Declined, ChallengeStatus::Cancelled] {
        for (from, to) in [(t[0], t[1]), (t[1], t[0])] {
            assert_eq!(violated(challenge(from, to).await), "preseason_challenges_pending_pair");
        }
        let undated = sqlx::query("update preseason_challenges set status = $2 where id = $1").bind(pending).bind(status);
        assert_eq!(violated(undated.execute(&s.db).await), "preseason_challenges_decided");
        sqlx::query(decide).bind(pending).bind(status).execute(&s.db).await.unwrap();
        // Une fois le défi traité, un nouveau est possible, dans l'autre sens aussi.
        pending = challenge(t[1], t[0]).await.unwrap();
    }
    // Cascades : équipe inscrite, puis organisation.
    assert!(ok(&s.db, "delete from season_teams where id = $1", &[t[2]]).await);
    assert_eq!(s.count("select count(*) from preseason_challenges").await, 4);
    assert!(ok(&s.db, "delete from organizations where id = $1", &[s.org]).await);
    assert_eq!(s.count("select count(*) from preseason_challenges").await, 0);
}
