//! Score : section « Score » de `/matchs/{id}` (saisie, validation, contestation).

use std::collections::HashMap;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use jiff::{SignedDuration, Timestamp};
use splat_core::Mode;
use splat_core::splatoon::STAGES;
use splat_db::week_config::{WeekConfig, set_week_config};
use splat_web::roles::Roles;
use splat_web::session::{SessionData, sign};
use splat_web::{AppState, Config, router};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

struct World {
    app: Router,
    db: PgPool,
    week: Uuid,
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

/// Match `scheduled` Alpha contre Bravo en semaine 1 ; `configured` : 7 manches imposées (Défense de zone, cartes 1 à 7).
async fn world(db: PgPool, configured: bool) -> World {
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
    let week: Uuid = sqlx::query_scalar("insert into weeks (organization_id, division_id, index, starts_at, ends_at) values ($1, $2, 1, $3::timestamptz, $4::timestamptz) returning id")
        .bind(org)
        .bind(div)
        .bind((now - SignedDuration::from_hours(24)).to_string())
        .bind((now + SignedDuration::from_hours(240)).to_string())
        .fetch_one(&db)
        .await
        .unwrap();
    if configured {
        let games = (1..=7).map(|n| (n, Mode::SZ, STAGES[n as usize].id.to_string())).collect();
        set_week_config(&db, week, &WeekConfig::Imposed { games }).await.unwrap();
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
    let m = insert(&db, "insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id, status, scheduled_at) values ($1, $2, $3, $3, $4, $5, 'scheduled', now()) returning id", &[org, div, week, sides[0], sides[1]]).await;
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
        week,
        m,
        cap_a: cookie(caps[0], false),
        cap_b: cookie(caps[1], false),
        outsider: cookie(extra[0], false),
        staff: cookie(extra[1], true),
    }
}

impl World {
    async fn page(&self, cookie: &str) -> String {
        let mut req = Request::get(format!("/matchs/{}", self.m));
        if !cookie.is_empty() {
            req = req.header("cookie", cookie);
        }
        let res = self.app.clone().oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap()
    }
    async fn post(&self, action: &str, cookie: &str, body: &str) -> (StatusCode, String) {
        let req = Request::post(format!("/matchs/{}/score{action}", self.m))
            .header("content-type", "application/x-www-form-urlencoded")
            .header("cookie", cookie)
            .body(Body::from(body.to_string()))
            .unwrap();
        let res = self.app.clone().oneshot(req).await.unwrap();
        (res.status(), String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap())
    }
    async fn status(&self) -> String {
        sqlx::query_scalar("select status::text from matches where id = $1").bind(self.m).fetch_one(&self.db).await.unwrap()
    }
    /// Alpha soumet 4-0.
    async fn submit_4_0(&self) {
        assert_eq!(self.post("", &self.cap_a, "g1=A&g2=A&g3=A&g4=A&g5=&g6=&g7=").await.0, StatusCode::SEE_OTHER);
    }
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn saisie_du_score(db: PgPool) {
    let w = world(db, true).await;
    // Rendu : formulaire de 7 manches aux capitaines seulement.
    let html = w.page(&w.cap_a).await;
    assert!(html.contains("Soumettre le score") && html.contains("name=\"g7\""), "{html}");
    assert!(html.contains(STAGES[1].name) && html.contains(Mode::SZ.name()), "{html}");
    assert!(!w.page(&w.outsider).await.contains("Soumettre le score"));
    let html = w.page(&w.staff).await;
    assert!(html.contains("En attente de la saisie par un capitaine.") && !html.contains("Soumettre le score"), "{html}");
    assert!(!w.page("").await.contains("Soumettre le score"));
    assert_eq!(w.post("", &w.outsider, "g1=A&g2=A&g3=A&g4=A").await.0, StatusCode::FORBIDDEN);

    // Soumissions invalides : message à côté du formulaire, saisie conservée.
    for (body, msg) in [
        ("g1=A&g3=A", "Manches non consécutives"),
        ("g1=A&g2=A&g3=A", "Aucune équipe n&#39;a 4 manches."),
        ("g1=A&g2=A&g3=A&g4=A&g5=B", "Manche jouée après la fin du match."),
        ("", "Aucune manche saisie."),
    ] {
        let (st, html) = w.post("", &w.cap_a, body).await;
        assert!(st == StatusCode::UNPROCESSABLE_ENTITY && html.contains(msg), "{body} : {html}");
    }
    let (_, html) = w.post("", &w.cap_a, "g1=A&g3=B").await;
    assert!(html.contains("<option value=\"B\" selected>Bravo</option>"), "{html}");
    assert_eq!(w.status().await, "scheduled");

    // Soumission valide.
    w.submit_4_0().await;
    assert_eq!(w.status().await, "awaiting_validation");
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn validation_par_l_adversaire(db: PgPool) {
    let w = world(db, true).await;
    w.submit_4_0().await;
    // Rendu : l'équipe qui a soumis attend, l'adversaire valide ou conteste.
    let html = w.page(&w.cap_a).await;
    assert!(html.contains("En attente de validation par l'adversaire jusqu'au ") && !html.contains("Contester"), "{html}");
    let html = w.page(&w.cap_b).await;
    assert!(html.contains("Alpha 4 – 0 Bravo") && html.contains("Valider") && html.contains("Contester"), "{html}");
    assert!(html.contains("validé automatiquement le "), "{html}");
    assert_eq!(w.post("/valider", &w.cap_a, "").await.0, StatusCode::FORBIDDEN);
    assert_eq!(w.post("/valider", &w.cap_b, "").await.0, StatusCode::SEE_OTHER);
    assert_eq!(w.status().await, "validated");
    let (st, html) = w.post("/valider", &w.cap_b, "").await;
    assert!(st == StatusCode::UNPROCESSABLE_ENTITY && html.contains("Le match n&#39;attend pas de validation."), "{html}");
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn contestation(db: PgPool) {
    let w = world(db, true).await;
    w.submit_4_0().await;
    let (st, html) = w.post("/contester", &w.cap_b, "reason=++").await;
    assert!(st == StatusCode::UNPROCESSABLE_ENTITY && html.contains("Le motif de la contestation est obligatoire."), "{html}");
    assert_eq!(w.status().await, "awaiting_validation");
    assert_eq!(w.post("/contester", &w.cap_a, "reason=non").await.0, StatusCode::FORBIDDEN);
    assert_eq!(w.post("/contester", &w.cap_b, "reason=Manche+3+mal+saisie").await.0, StatusCode::SEE_OTHER);
    assert_eq!(w.status().await, "disputed");
    // Rendu : contesté, motif, lien staff.
    let html = w.page(&w.cap_a).await;
    assert!(html.contains("En attente du staff.") && html.contains("Motif : Manche 3 mal saisie"), "{html}");
    assert!(!html.contains("Trancher le litige"));
    assert!(w.page(&w.staff).await.contains(&format!("href=\"/admin/a-traiter/{}\">Trancher le litige", w.m)));
    assert!(!w.page(&w.outsider).await.contains("Manche 3 mal saisie"));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn semaine_non_configuree_puis_pickban(db: PgPool) {
    let w = world(db, false).await;
    let html = w.page(&w.cap_a).await;
    assert!(html.contains("ne sont pas encore configurées") && !html.contains("Soumettre le score"), "{html}");
    sqlx::query("update weeks set map_mode = 'pickban' where id = $1").bind(w.week).execute(&w.db).await.unwrap();
    let html = w.page(&w.cap_a).await;
    assert!(
        html.contains("Le pick/ban se déroule dans le fil Discord du match.") && !html.contains("Soumettre le score"),
        "{html}"
    );
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn auteur_parti_du_roster(db: PgPool) {
    let w = world(db, true).await;
    w.submit_4_0().await;
    sqlx::query("update roster_entries set left_at = now() where user_id = (select reported_by from matches where id = $1)")
        .bind(w.m)
        .execute(&w.db)
        .await
        .unwrap();
    let html = w.page(&w.cap_b).await;
    assert!(html.contains("Valider") && html.contains("Contester"), "{html}");
    assert_eq!(w.post("/contester", &w.cap_b, "reason=Score+faux").await.0, StatusCode::SEE_OTHER);
    assert_eq!(w.status().await, "disputed");
}
