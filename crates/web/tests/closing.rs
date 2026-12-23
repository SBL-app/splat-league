//! Écran de clôture de saison `/admin/saisons/{id}/cloture` : autorisation, rendu, actions.

use std::collections::HashMap;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, Response, StatusCode};
use http_body_util::BodyExt;
use splat_web::roles::Roles;
use splat_web::session::{SessionData, sign};
use splat_web::{AppState, Config, router};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

struct Ctx {
    app: Router,
    db: PgPool,
    admin: String,
    staff: String,
    season: Uuid,
    division: Uuid,
    /// A, B, C à égalité circulaire, D dernier.
    teams: Vec<Uuid>,
}

async fn q(db: &PgPool, sql: &'static str, binds: &[Uuid]) -> Uuid {
    let mut query = sqlx::query_scalar(sql);
    for b in binds {
        query = query.bind(*b);
    }
    query.fetch_one(db).await.unwrap()
}

/// Saison en cours : A bat B, B bat C, C bat A (4-2), D perd tout 0-4.
async fn setup(db: PgPool) -> Ctx {
    let env: HashMap<String, String> = [
        ("DATABASE_URL", "x"),
        ("SESSION_SECRET", "test-secret"),
        ("DISCORD_CLIENT_ID", "cid"),
        ("DISCORD_CLIENT_SECRET", "csecret"),
        ("DISCORD_REDIRECT_URI", "http://localhost:3000/auth/discord/callback"),
        ("DISCORD_GUILD_ID", "guild1"),
    ]
    .into_iter()
    .map(|(k, v)| (k.into(), v.into()))
    .collect();
    let org = q(&db, "insert into organizations (discord_guild_id, name) values ('guild1', 'Org') returning id", &[]).await;
    let user = q(&db, "insert into users (discord_id, discord_username) values ('d1', 'alice') returning id", &[]).await;
    let league = q(&db, "insert into leagues (organization_id, name) values ($1, 'L') returning id", &[org]).await;
    let season = q(
        &db,
        "insert into seasons (organization_id, league_id, name, status, first_monday) values ($1, $2, 'Saison 1', 'running', '2027-01-04') returning id",
        &[org, league],
    )
    .await;
    let division = q(
        &db,
        "insert into divisions (organization_id, season_id, rank, name) values ($1, $2, 1, 'D1') returning id",
        &[org, season],
    )
    .await;
    let week = q(
        &db,
        "insert into weeks (organization_id, division_id, index, starts_at, ends_at) values ($1, $2, 1, '2027-01-04T00:00:00Z', '2027-01-10T23:59:59Z') returning id",
        &[org, division],
    )
    .await;
    let mut teams = vec![];
    for name in ["Alpha", "Bravo", "Charlie", "Delta"] {
        let t: Uuid = sqlx::query_scalar("insert into teams (organization_id, name) values ($1, $2) returning id")
            .bind(org)
            .bind(name)
            .fetch_one(&db)
            .await
            .unwrap();
        teams.push(
            q(
                &db,
                "insert into season_teams (organization_id, season_id, team_id, division_id) values ($1, $2, $3, $4) returning id",
                &[org, season, t, division],
            )
            .await,
        );
    }
    let (a, b, c, d) = (teams[0], teams[1], teams[2], teams[3]);
    for (x, y, games) in [(a, b, "AAABBA"), (b, c, "AAABBA"), (c, a, "AAABBA"), (a, d, "AAAA"), (b, d, "AAAA"), (c, d, "AAAA")] {
        let m = q(
            &db,
            "insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id, status)
             values ($1, $2, $3, $3, $4, $5, 'validated') returning id",
            &[org, division, week, x, y],
        )
        .await;
        for (n, w) in games.chars().enumerate() {
            sqlx::query("insert into games (organization_id, match_id, number, mode, stage, winner) values ($1, $2, $3, 'SZ', 'scorch-gorge', $4)")
                .bind(org)
                .bind(m)
                .bind(n as i32 + 1)
                .bind(w.to_string())
                .execute(&db)
                .await
                .unwrap();
        }
    }
    let now = jiff::Timestamp::now().as_millisecond();
    let cookie = |admin, staff| {
        let s = SessionData { user_id: user, roles: Roles { admin, staff }, roles_checked_at: now };
        format!("__session={}", sign(&["test-secret".to_string()], &s))
    };
    let app = router(AppState::new(db.clone(), Config::parse(&env).unwrap()));
    Ctx { app, db, admin: cookie(true, true), staff: cookie(false, true), season, division, teams }
}

impl Ctx {
    async fn get(&self, uri: &str, cookie: &str) -> (StatusCode, String) {
        let req = Request::get(uri).header("cookie", cookie).body(Body::empty()).unwrap();
        read(self.app.clone().oneshot(req).await.unwrap()).await
    }

    async fn post(&self, uri: &str, cookie: &str, form: &str) -> (StatusCode, String) {
        let req = Request::post(uri)
            .header("cookie", cookie)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from(form.to_string()))
            .unwrap();
        read(self.app.clone().oneshot(req).await.unwrap()).await
    }

    async fn count(&self, sql: &'static str) -> i64 {
        sqlx::query_scalar(sql).fetch_one(&self.db).await.unwrap()
    }

    fn base(&self) -> String {
        format!("/admin/saisons/{}/cloture", self.season)
    }
}

async fn read(res: Response<Body>) -> (StatusCode, String) {
    let status = res.status();
    if status.is_redirection() {
        return (status, res.headers()["location"].to_str().unwrap().to_string());
    }
    (status, String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap())
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn acces_reserve_aux_admins(db: PgPool) {
    let c = setup(db).await;
    let base = c.base();
    assert_eq!(c.get(&base, &c.staff).await.0, StatusCode::FORBIDDEN);
    assert_eq!(c.get(&base, "").await.0, StatusCode::SEE_OTHER);
    for uri in [format!("{base}/departage"), format!("{base}/clore")] {
        assert_eq!(c.post(&uri, &c.staff, "").await.0, StatusCode::FORBIDDEN, "POST {uri}");
        assert_eq!(c.post(&uri, "", "").await.0, StatusCode::SEE_OTHER, "POST {uri}");
    }
    assert_eq!(c.get(&format!("/admin/saisons/{}/cloture", Uuid::new_v4()), &c.admin).await.0, StatusCode::NOT_FOUND);
    assert_eq!(c.count("select count(*) from bot_events").await, 0);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn rapport_avec_alerte_d_egalite(db: PgPool) {
    let c = setup(db).await;
    let (st, html) = c.get(&c.base(), &c.admin).await;
    assert_eq!(st, StatusCode::OK);
    assert!(html.contains("Clôture de la saison") && html.contains("Tous les matchs sont terminés."), "{html}");
    assert!(html.contains("card-accent") && html.contains("role=\"alert\"") && html.contains("Égalité persistante au rang 1"));
    // Paires du groupe dans l'ordre du classement (ids aléatoires) : une case par paire, ordre libre.
    assert!(html.contains("Alpha contre Bravo") || html.contains("Bravo contre Alpha"), "{html}");
    assert_eq!(html.matches("name=\"pair\"").count(), 3);
    assert!(html.contains("rank-badge"));
    assert!(html.contains("Clore la saison"));
    assert_eq!(c.count("select count(*) from bot_events where kind = 'season.tie_detected'").await, 1);
    c.get(&c.base(), &c.admin).await;
    assert_eq!(c.count("select count(*) from bot_events where kind = 'season.tie_detected'").await, 1);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn creation_des_matchs_de_departage(db: PgPool) {
    let c = setup(db).await;
    let uri = format!("{}/departage", c.base());
    let (a, b, d) = (c.teams[0], c.teams[1], c.teams[3]);
    let div = c.division;

    let (st, html) = c.post(&uri, &c.admin, &format!("division_id={div}&starts_on=2027-02-01&pair={a}%3A{d}")).await;
    assert!(st == StatusCode::UNPROCESSABLE_ENTITY && html.contains("encore à égalité"), "{st} {html}");
    let (st, html) = c.post(&uri, &c.admin, &format!("division_id={div}&starts_on=2027-02-02&pair={a}%3A{b}")).await;
    assert!(st == StatusCode::UNPROCESSABLE_ENTITY && html.contains("lundi"), "{st}");
    assert_eq!(
        c.post(&uri, &c.admin, &format!("division_id={}&starts_on=2027-02-01", Uuid::new_v4())).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        c.post(&uri, &c.admin, &format!("division_id={div}&starts_on=2027-02-01&pair=x")).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(c.count("select count(*) from matches where kind = 'tiebreak'").await, 0);

    let form = format!("division_id={div}&starts_on=2027-02-01&pair={a}%3A{b}&pair={b}%3A{}", c.teams[2]);
    assert_eq!(c.post(&uri, &c.admin, &form).await, (StatusCode::SEE_OTHER, c.base()));
    assert_eq!(c.count("select count(*) from matches where kind = 'tiebreak'").await, 2);
    assert_eq!(c.count("select count(*) from weeks where kind = 'tiebreak' and index = 2").await, 1);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn cloture_de_la_saison(db: PgPool) {
    let c = setup(db).await;
    let uri = format!("{}/clore", c.base());
    // Fenêtre de confirmation : égalité restante annoncée.
    let html = c.get(&c.base(), &c.admin).await.1;
    assert!(html.contains("popovertarget=\"clore\"") && html.contains("partagent le rang 1"), "{html}");

    // Match en attente : refus avec la liste.
    let form = format!("division_id={}&starts_on=2027-02-01&pair={}%3A{}", c.division, c.teams[0], c.teams[1]);
    assert_eq!(c.post(&format!("{}/departage", c.base()), &c.admin, &form).await.0, StatusCode::SEE_OTHER);
    let (st, html) = c.post(&uri, &c.admin, "").await;
    assert!(st == StatusCode::UNPROCESSABLE_ENTITY && html.contains("matchs non terminés : Alpha – Bravo (semaine 2)"), "{html}");
    assert!(html.contains("1 match(s) à terminer d&#39;abord") || html.contains("1 match(s) à terminer d'abord"));
    assert!(!html.contains("popovertarget=\"clore\""));

    // Égalité restante acceptée (rang partagé).
    sqlx::query("delete from matches where kind = 'tiebreak'").execute(&c.db).await.unwrap();
    assert_eq!(c.post(&uri, &c.admin, "").await, (StatusCode::SEE_OTHER, c.base()));
    assert_eq!(c.count("select count(*) from seasons where status = 'finished'").await, 1);
    let (st, html) = c.get(&c.base(), &c.admin).await;
    assert!(
        st == StatusCode::OK && html.contains("seule une saison en cours peut être close") && !html.contains("Clore la saison")
    );
}
