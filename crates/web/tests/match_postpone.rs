//! Reports : section « Report » de `/matchs/{id}` (demande, accord, refus) et section « Reports » de `/admin/a-traiter`.

use std::collections::HashMap;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use jiff::{SignedDuration, Timestamp};
use splat_web::roles::Roles;
use splat_web::session::{SessionData, sign};
use splat_web::{AppState, Config, router};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

struct World {
    app: Router,
    db: PgPool,
    org: Uuid,
    div: Uuid,
    a: Uuid,
    m: Uuid,
    cap_a: String,
    cap_b: String,
    outsider: String,
    staff: String,
}

async fn insert(db: &PgPool, sql: &'static str, binds: &[Uuid]) -> Uuid {
    let mut q = sqlx::query_scalar::<_, Uuid>(sql);
    for b in binds {
        q = q.bind(*b);
    }
    q.fetch_one(db).await.unwrap()
}

/// Match `unscheduled` en semaine 1 (de hier à dans 10 jours) ; `catchup` : avec une semaine 5 de rattrapage.
async fn world(db: PgPool, catchup: bool) -> World {
    let env: HashMap<String, String> = [
        ("DATABASE_URL", "x"),
        ("SESSION_SECRET", "test-secret"),
        ("DISCORD_CLIENT_ID", "c"),
        ("DISCORD_CLIENT_SECRET", "c"),
        ("DISCORD_REDIRECT_URI", "http://localhost/cb"),
        ("DISCORD_GUILD_ID", "g1"),
    ]
    .into_iter()
    .map(|(k, v)| (k.into(), v.into()))
    .collect();
    let org = insert(
        &db,
        "insert into organizations (discord_guild_id, name, timezone) values ('g1', 'Ligue', 'Europe/Paris') returning id",
        &[],
    )
    .await;
    let league = insert(&db, "insert into leagues (organization_id, name) values ($1, 'L') returning id", &[org]).await;
    let season = insert(&db, "insert into seasons (organization_id, league_id, name, first_monday, status) values ($1, $2, 'S', '2027-01-04', 'running') returning id", &[org, league]).await;
    let div = insert(
        &db,
        "insert into divisions (organization_id, season_id, rank, name) values ($1, $2, 1, 'D1') returning id",
        &[org, season],
    )
    .await;
    let now = Timestamp::now();
    let week_sql = "insert into weeks (organization_id, division_id, index, starts_at, ends_at, kind) values ($1, $2, $3, $4::timestamptz, $5::timestamptz, $6::week_kind) returning id";
    let add_week = |index: i32, from: i64, to: i64, kind: &'static str| {
        let db = db.clone();
        async move {
            sqlx::query_scalar::<_, Uuid>(week_sql)
                .bind(org)
                .bind(div)
                .bind(index)
                .bind((now + SignedDuration::from_hours(from)).to_string())
                .bind((now + SignedDuration::from_hours(to)).to_string())
                .bind(kind)
                .fetch_one(&db)
                .await
                .unwrap()
        }
    };
    let week = add_week(1, -24, 240, "regular").await;
    if catchup {
        add_week(5, 24 * 28, 24 * 35, "catchup").await;
    }
    let mut sides = vec![];
    let mut caps = vec![];
    for name in ["Alpha", "Bravo"] {
        let team: Uuid = sqlx::query_scalar("insert into teams (organization_id, name) values ($1, $2) returning id")
            .bind(org)
            .bind(name)
            .fetch_one(&db)
            .await
            .unwrap();
        let st = insert(
            &db,
            "insert into season_teams (organization_id, season_id, team_id, division_id) values ($1, $2, $3, $4) returning id",
            &[org, season, team, div],
        )
        .await;
        let u: Uuid = sqlx::query_scalar("insert into users (discord_id, discord_username) values ($1, $2) returning id")
            .bind(format!("d-{name}"))
            .bind(format!("cap{name}"))
            .fetch_one(&db)
            .await
            .unwrap();
        sqlx::query("insert into roster_entries (organization_id, season_id, season_team_id, user_id, is_captain, joined_at) values ($1, $2, $3, $4, true, '2020-01-01T00:00:00Z')")
            .bind(org).bind(season).bind(st).bind(u).execute(&db).await.unwrap();
        sides.push(st);
        caps.push(u);
    }
    let m = insert(&db, "insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id) values ($1, $2, $3, $3, $4, $5) returning id", &[org, div, week, sides[0], sides[1]]).await;
    let mut extra = vec![];
    for name in ["outsider", "staff"] {
        let u: Uuid = sqlx::query_scalar("insert into users (discord_id, discord_username) values ($1, $2) returning id")
            .bind(format!("d-{name}"))
            .bind(name)
            .fetch_one(&db)
            .await
            .unwrap();
        extra.push(u);
    }
    let cookie = |user_id, staff| {
        let s = SessionData { user_id, roles: Roles { admin: false, staff }, roles_checked_at: now.as_millisecond() };
        format!("__session={}", sign(&["test-secret".to_string()], &s))
    };
    World {
        app: router(AppState::new(db.clone(), Config::parse(&env).unwrap())),
        db,
        org,
        div,
        a: sides[0],
        m,
        cap_a: cookie(caps[0], false),
        cap_b: cookie(caps[1], false),
        outsider: cookie(extra[0], false),
        staff: cookie(extra[1], true),
    }
}

impl World {
    async fn send(&self, req: axum::http::request::Builder, cookie: &str) -> (StatusCode, String, String) {
        let req = if cookie.is_empty() { req } else { req.header("cookie", cookie) };
        let res = self.app.clone().oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
        let loc = res.headers().get("location").map(|l| l.to_str().unwrap().to_string()).unwrap_or_default();
        (res.status(), loc, String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap())
    }
    async fn get(&self, uri: &str, cookie: &str) -> (StatusCode, String) {
        let (s, _, b) = self.send(Request::get(uri), cookie).await;
        (s, b)
    }
    async fn post(&self, uri: &str, cookie: &str) -> (StatusCode, String, String) {
        self.send(Request::post(uri).header("content-type", "application/x-www-form-urlencoded"), cookie).await
    }
    async fn page(&self, cookie: &str) -> String {
        self.get(&format!("/matchs/{}", self.m), cookie).await.1
    }
    async fn request(&self, cookie: &str) -> (StatusCode, String, String) {
        self.post(&format!("/matchs/{}/reports", self.m), cookie).await
    }
    async fn respond(&self, cookie: &str, p: Uuid, action: &str) -> (StatusCode, String, String) {
        self.post(&format!("/matchs/{}/reports/{p}/{action}", self.m), cookie).await
    }
    async fn last(&self) -> (Uuid, String) {
        sqlx::query_as("select id, status::text from postponements where match_id = $1 order by created_at desc, id limit 1")
            .bind(self.m)
            .fetch_one(&self.db)
            .await
            .unwrap()
    }
    async fn week_kind(&self) -> String {
        sqlx::query_scalar("select w.kind::text from matches m join weeks w on w.id = m.week_id where m.id = $1")
            .bind(self.m)
            .fetch_one(&self.db)
            .await
            .unwrap()
    }
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn demande_accord_validation_staff_puis_rattrapage(db: PgPool) {
    let w = world(db, true).await;
    // Visibilité : capitaines et staff seulement ; seul un capitaine peut demander.
    assert!(!w.page("").await.contains("Demander un report"));
    assert!(!w.page(&w.outsider).await.contains("Reports utilisés"));
    let html = w.page(&w.staff).await;
    assert!(
        html.contains("Reports utilisés cette saison : Alpha 0/2 · Bravo 0/2") && !html.contains("Demander un report"),
        "{html}"
    );
    assert!(w.page(&w.cap_a).await.contains("Demander un report"));
    assert_eq!(w.request(&w.outsider).await.0, StatusCode::FORBIDDEN);
    assert_eq!(w.request("").await.0, StatusCode::SEE_OTHER);

    let (st, loc, _) = w.request(&w.cap_a).await;
    assert_eq!((st, loc), (StatusCode::SEE_OTHER, format!("/matchs/{}", w.m)));
    let (p, status) = w.last().await;
    assert_eq!(status, "pending_team");
    let html = w.page(&w.cap_b).await;
    assert!(html.contains("Demandé par Alpha — en attente de l&#39;équipe adverse") && html.contains("reporté"), "{html}");
    assert!(html.contains(&format!("/reports/{p}/accepter")) && html.contains("Alpha 1/2"));
    assert!(!w.page(&w.cap_a).await.contains(&format!("/reports/{p}/accepter")), "pas de réponse à sa propre demande");
    assert_eq!(w.respond(&w.cap_a, p, "accepter").await.0, StatusCode::FORBIDDEN);
    assert_eq!(w.respond(&w.outsider, p, "accepter").await.0, StatusCode::FORBIDDEN);
    assert_eq!(w.respond(&w.cap_b, Uuid::new_v4(), "accepter").await.0, StatusCode::NOT_FOUND);

    assert_eq!(w.respond(&w.cap_b, p, "accepter").await.0, StatusCode::SEE_OTHER);
    assert_eq!(w.last().await.1, "pending_staff");

    // File staff : section « Reports » avec la semaine de destination.
    let (st, html) = w.get("/admin/a-traiter", &w.staff).await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        html.contains("Reports (1)") && html.contains("Semaine 5 (rattrapage), du ") && html.contains("Alpha contre Bravo"),
        "{html}"
    );
    let valider = format!("/admin/a-traiter/reports/{p}/valider");
    assert_eq!(w.post(&valider, &w.cap_a).await.0, StatusCode::FORBIDDEN);
    assert_eq!(w.post(&valider, "").await.0, StatusCode::SEE_OTHER);
    assert_eq!(w.last().await.1, "pending_staff");
    let (st, loc, _) = w.post(&valider, &w.staff).await;
    assert_eq!((st, loc.as_str()), (StatusCode::SEE_OTHER, "/admin/a-traiter"));
    assert_eq!((w.last().await.1, w.week_kind().await), ("approved".into(), "catchup".into()));
    assert!(w.get("/admin/a-traiter", &w.staff).await.1.contains("Reports (0)"));

    // Le match apparaît dans la semaine de rattrapage de la division.
    let (_, html) = w.get(&format!("/divisions/{}", w.div), "").await;
    let catchup = html.find("Semaine 5 (rattrapage)").expect("semaine de rattrapage");
    assert!(html[catchup..].contains("(reporté)"), "{html}");

    // Déjà traité, puis déjà en rattrapage.
    let (st, _, html) = w.post(&valider, &w.staff).await;
    assert!(st == StatusCode::UNPROCESSABLE_ENTITY && html.contains("Ce report a déjà été traité."), "{html}");
    let (st, _, html) = w.request(&w.cap_b).await;
    assert!(st == StatusCode::UNPROCESSABLE_ENTITY && html.contains("Le match est déjà en semaine de rattrapage."), "{html}");
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn refus_adverse_et_refus_staff(db: PgPool) {
    let w = world(db, true).await;
    w.request(&w.cap_a).await;
    let (p, _) = w.last().await;
    assert_eq!(w.respond(&w.cap_b, p, "refuser").await.0, StatusCode::SEE_OTHER);
    assert_eq!(w.last().await.1, "rejected");
    assert!(w.page(&w.cap_a).await.contains("Demandé par Alpha — refusé"));
    let (st, _, html) = w.respond(&w.cap_b, p, "accepter").await;
    assert!(st == StatusCode::UNPROCESSABLE_ENTITY && html.contains("Ce report a déjà reçu une réponse."), "{html}");

    w.request(&w.cap_a).await;
    let (p, _) = w.last().await;
    w.respond(&w.cap_b, p, "accepter").await;
    assert_eq!(w.post(&format!("/admin/a-traiter/reports/{p}/refuser"), &w.staff).await.0, StatusCode::SEE_OTHER);
    assert_eq!((w.last().await.1, w.week_kind().await), ("rejected".into(), "regular".into()));
    assert_eq!(w.post(&format!("/admin/a-traiter/reports/{}/refuser", Uuid::new_v4()), &w.staff).await.0, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn quota_atteint_et_report_deja_en_attente(db: PgPool) {
    let w = world(db, true).await;
    w.request(&w.cap_a).await;
    let (st, _, html) = w.request(&w.cap_a).await;
    assert!(st == StatusCode::UNPROCESSABLE_ENTITY && html.contains("Un report est déjà en attente pour ton équipe."), "{html}");
    sqlx::query("update postponements set status = 'approved'").execute(&w.db).await.unwrap();
    sqlx::query("insert into postponements (organization_id, match_id, season_team_id, status) values ($1, $2, $3, 'approved')")
        .bind(w.org)
        .bind(w.m)
        .bind(w.a)
        .execute(&w.db)
        .await
        .unwrap();
    let (st, _, html) = w.request(&w.cap_a).await;
    assert!(st == StatusCode::UNPROCESSABLE_ENTITY && html.contains("Quota atteint : 2 reports par saison."), "{html}");
    assert!(html.contains("Alpha 2/2"));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn validation_sans_semaine_de_rattrapage(db: PgPool) {
    let w = world(db, false).await;
    w.request(&w.cap_a).await;
    let (p, _) = w.last().await;
    w.respond(&w.cap_b, p, "accepter").await;
    assert!(w.get("/admin/a-traiter", &w.staff).await.1.contains("Aucune semaine de rattrapage"));
    let (st, _, html) = w.post(&format!("/admin/a-traiter/reports/{p}/valider"), &w.staff).await;
    assert!(st == StatusCode::UNPROCESSABLE_ENTITY && html.contains("crée-la avant de valider"), "{html}");
    assert_eq!(w.last().await.1, "pending_staff");
}
