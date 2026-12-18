//! Section « Planification » de `/matchs/{id}` : visibilité, proposition, acceptation, retrait, heure fixée par le staff.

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

/// Match `unscheduled` dont la semaine court de hier à dans 10 jours.
async fn world(db: PgPool) -> World {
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
    let (start, end) = (now - SignedDuration::from_hours(24), now + SignedDuration::from_hours(240));
    let week: Uuid = sqlx::query_scalar("insert into weeks (organization_id, division_id, index, starts_at, ends_at, kind) values ($1, $2, 1, $3::timestamptz, $4::timestamptz, 'regular') returning id")
        .bind(org).bind(div).bind(start.to_string()).bind(end.to_string()).fetch_one(&db).await.unwrap();
    let mut sides = vec![];
    let mut cookies = vec![];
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
        cookies.push(u);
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
        m,
        cap_a: cookie(cookies[0], false),
        cap_b: cookie(cookies[1], false),
        outsider: cookie(extra[0], false),
        staff: cookie(extra[1], true),
    }
}

impl World {
    async fn send(&self, req: axum::http::request::Builder, cookie: &str, body: String) -> (StatusCode, String, String) {
        let req = if cookie.is_empty() { req } else { req.header("cookie", cookie) };
        let res = self.app.clone().oneshot(req.body(Body::from(body)).unwrap()).await.unwrap();
        let loc = res.headers().get("location").map(|l| l.to_str().unwrap().to_string()).unwrap_or_default();
        (res.status(), loc, String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap())
    }
    async fn get(&self, uri: &str, cookie: &str) -> (StatusCode, String) {
        let (s, _, b) = self.send(Request::get(uri), cookie, String::new()).await;
        (s, b)
    }
    async fn post(&self, uri: &str, cookie: &str, form: &str) -> (StatusCode, String, String) {
        let req = Request::post(uri).header("content-type", "application/x-www-form-urlencoded");
        self.send(req, cookie, form.to_string()).await
    }
    async fn propose(&self, cookie: &str, starts_at: &str) -> (StatusCode, String, String) {
        self.post(&format!("/matchs/{}/creneaux", self.m), cookie, &format!("starts_at={starts_at}")).await
    }
    async fn open_slot(&self) -> Uuid {
        sqlx::query_scalar("select id from slot_proposals where match_id = $1 and status = 'open'")
            .bind(self.m)
            .fetch_one(&self.db)
            .await
            .unwrap()
    }
    async fn match_status(&self) -> String {
        sqlx::query_scalar("select status::text from matches where id = $1").bind(self.m).fetch_one(&self.db).await.unwrap()
    }
}

/// `datetime-local` (heure de Paris) à 21:00, `days` jours plus tard.
fn local(days: i64) -> String {
    let t = Timestamp::now() + SignedDuration::from_hours(24 * days);
    let z = t.to_zoned_datetime(jiff::tz::TimeZone::get("Europe/Paris").unwrap());
    format!("{:04}-{:02}-{:02}T21%3A00", z.year(), z.month(), z.day())
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn la_section_n_est_visible_que_des_capitaines_et_du_staff(db: PgPool) {
    let w = world(db).await;
    let uri = format!("/matchs/{}", w.m);
    let (st, html) = w.get(&uri, "").await;
    assert!(st == StatusCode::OK && html.contains("Alpha contre Bravo") && !html.contains("Planification"));
    let (_, html) = w.get(&uri, &w.outsider).await;
    assert!(!html.contains("Planification"));
    let (_, html) = w.get(&uri, &w.cap_a).await;
    assert!(html.contains("Planification") && html.contains("Proposer un créneau") && !html.contains("Fixer l'heure"), "{html}");
    let (_, html) = w.get(&uri, &w.staff).await;
    assert!(html.contains("Fixer l'heure") && !html.contains("Proposer un créneau"));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn proposition_acceptation_et_refus_de_l_auteur(db: PgPool) {
    let w = world(db).await;
    let (st, loc, _) = w.propose(&w.cap_a, &local(3)).await;
    assert_eq!((st, loc.as_str()), (StatusCode::SEE_OTHER, format!("/matchs/{}", w.m).as_str()));
    let slot = w.open_slot().await;
    let accept = format!("/matchs/{}/creneaux/{slot}/accepter", w.m);

    let (_, html) = w.get(&format!("/matchs/{}", w.m), &w.cap_b).await;
    assert!(html.contains("proposé par capAlpha") && html.contains("Accepter") && !html.contains("Retirer"), "{html}");
    let (_, html) = w.get(&format!("/matchs/{}", w.m), &w.cap_a).await;
    assert!(html.contains("Retirer") && !html.contains("Accepter"));

    assert_eq!(w.post(&accept, &w.cap_a, "").await.0, StatusCode::FORBIDDEN);
    assert_eq!(w.post(&accept, &w.outsider, "").await.0, StatusCode::FORBIDDEN);
    assert_eq!(w.post(&accept, "", "").await.0, StatusCode::SEE_OTHER);
    assert_eq!(w.match_status().await, "unscheduled");

    assert_eq!(w.post(&accept, &w.cap_b, "").await.0, StatusCode::SEE_OTHER);
    assert_eq!(w.match_status().await, "scheduled");
    let (_, html) = w.get(&format!("/matchs/{}", w.m), &w.cap_b).await;
    assert!(html.contains("accepté") && !html.contains("Proposer un créneau"));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn creneau_invalide_ou_hors_semaine_affiche_le_message(db: PgPool) {
    let w = world(db).await;
    let (st, _, html) = w.propose(&w.cap_a, &local(30)).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("le créneau doit tomber dans la semaine du match") && html.contains("Planification"), "{html}");
    let (st, _, html) = w.propose(&w.cap_a, "n-importe-quoi").await;
    assert!(st == StatusCode::UNPROCESSABLE_ENTITY && html.contains("Date et heure invalides."));
    assert_eq!(w.propose(&w.outsider, &local(3)).await.0, StatusCode::FORBIDDEN);
    assert_eq!(w.propose("", &local(3)).await.0, StatusCode::SEE_OTHER);
    let n: i64 = sqlx::query_scalar("select count(*) from slot_proposals").fetch_one(&w.db).await.unwrap();
    assert_eq!(n, 0);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn retrait_par_l_auteur_seulement(db: PgPool) {
    let w = world(db).await;
    w.propose(&w.cap_a, &local(3)).await;
    let slot = w.open_slot().await;
    let uri = format!("/matchs/{}/creneaux/{slot}/retirer", w.m);
    assert_eq!(w.post(&uri, &w.cap_b, "").await.0, StatusCode::FORBIDDEN);
    assert_eq!(w.post(&uri, &w.cap_a, "").await.0, StatusCode::SEE_OTHER);
    let (st, _, html) = w.post(&uri, &w.cap_a, "").await;
    assert!(st == StatusCode::UNPROCESSABLE_ENTITY && html.contains("créneau plus ouvert"), "{html}");
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn le_staff_fixe_l_heure_sans_contrainte_de_semaine(db: PgPool) {
    let w = world(db).await;
    let uri = format!("/matchs/{}/creneaux/fixer", w.m);
    let form = format!("starts_at={}", local(30));
    assert_eq!(w.post(&uri, "", &form).await.0, StatusCode::SEE_OTHER);
    assert_eq!(w.post(&uri, &w.cap_a, &form).await.0, StatusCode::FORBIDDEN);
    assert_eq!(w.match_status().await, "unscheduled");
    assert_eq!(w.post(&uri, &w.staff, &form).await.0, StatusCode::SEE_OTHER);
    assert_eq!(w.match_status().await, "scheduled");
    let (st, _, html) = w.post(&uri, &w.staff, "starts_at=").await;
    assert!(st == StatusCode::UNPROCESSABLE_ENTITY && html.contains("Date et heure invalides."));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn creneaux_a_traiter_sur_mon_espace(db: PgPool) {
    let w = world(db).await;
    w.propose(&w.cap_a, &local(3)).await;
    let (_, html) = w.get("/moi", &w.cap_b).await;
    assert!(
        html.contains("Créneaux à traiter")
            && html.contains("capAlpha (Alpha) propose")
            && html.contains(&format!("/matchs/{}", w.m)),
        "{html}"
    );
    let (_, html) = w.get("/moi", &w.cap_a).await;
    assert!(html.contains("Aucun créneau en attente"));
}
