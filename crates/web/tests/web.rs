//! Port de `auth.server.test.ts` et des routes : base réelle, API Discord remplacée par un double local.

use std::collections::HashMap;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, Response, StatusCode};
use axum::routing::{get, post};
use http_body_util::BodyExt;
use splat_web::roles::Roles;
use splat_web::session::{SessionData, sign, verify};
use splat_web::{AppState, Config, router};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

fn config() -> Config {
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
    Config::parse(&env).unwrap()
}

fn secrets() -> Vec<String> {
    vec!["test-secret".into()]
}

/// Double de l'API Discord : échange du code, profil, membre (`None` = non membre, 404).
async fn discord_double(member_roles: Option<Vec<&'static str>>) -> String {
    let member = move || {
        let roles = member_roles.clone();
        async move {
            match roles {
                Some(r) => (StatusCode::OK, axum::Json(serde_json::json!({ "roles": r }))),
                None => (StatusCode::NOT_FOUND, axum::Json(serde_json::json!({}))),
            }
        }
    };
    let app = Router::new()
        .route(
            "/oauth2/token",
            post(|| async { axum::Json(serde_json::json!({ "access_token": "ACCESS-TOKEN-DOUBLE", "token_type": "Bearer" })) }),
        )
        .route(
            "/users/@me",
            get(|headers: axum::http::HeaderMap| async move {
                assert_eq!(headers["authorization"], "Bearer ACCESS-TOKEN-DOUBLE");
                axum::Json(serde_json::json!({ "id": "d42", "username": "alice" }))
            }),
        )
        .route("/users/@me/guilds/guild1/member", get(member));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}")
}

async fn app(db: &PgPool, with_org: bool, member_roles: Option<Vec<&'static str>>) -> Router {
    if with_org {
        sqlx::query("insert into organizations (discord_guild_id, name, admin_role_id, staff_role_id) values ('guild1', 'Org', 'R_ADMIN', 'R_STAFF')")
            .execute(db)
            .await
            .unwrap();
    }
    let mut state = AppState::new(db.clone(), config());
    state.discord_api = discord_double(member_roles).await;
    router(state)
}

async fn send(app: &Router, uri: &str, cookie: &str) -> Response<Body> {
    let req = Request::get(uri).header("cookie", cookie).body(Body::empty()).unwrap();
    app.clone().oneshot(req).await.unwrap()
}

fn location(res: &Response<Body>) -> &str {
    res.headers()["location"].to_str().unwrap()
}

fn set_cookies(res: &Response<Body>) -> Vec<String> {
    res.headers().get_all("set-cookie").iter().map(|v| v.to_str().unwrap().to_string()).collect()
}

/// `nom=valeur; nom2=valeur2` à partir des Set-Cookie.
fn cookie_of(res: &Response<Body>) -> String {
    set_cookies(res).iter().map(|c| c.split(';').next().unwrap().to_string()).collect::<Vec<_>>().join("; ")
}

async fn body(res: Response<Body>) -> String {
    String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap()
}

/// Démarre le flux : cookie OAuth, `state` envoyé à Discord, réponse.
async fn begin(app: &Router, query: &str) -> (String, String, Response<Body>) {
    let res = send(app, &format!("/auth/discord{query}"), "").await;
    let loc = url::Url::parse(location(&res)).unwrap();
    let state = loc.query_pairs().find(|(k, _)| k == "state").unwrap().1.to_string();
    (cookie_of(&res), state, res)
}

async fn login(app: &Router, query: &str) -> Response<Body> {
    let (cookie, state, _) = begin(app, query).await;
    send(app, &format!("/auth/discord/callback?code=c&state={state}"), &cookie).await
}

fn session_of(res: &Response<Body>) -> SessionData {
    let c = set_cookies(res).into_iter().find(|c| c.starts_with("__session=")).unwrap();
    verify(&secrets(), c.split(';').next().unwrap().trim_start_matches("__session=")).unwrap()
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn start_redirige_vers_discord_avec_pkce(db: PgPool) {
    let app = app(&db, true, None).await;
    let (_, _, res) = begin(&app, "").await;
    let loc = url::Url::parse(location(&res)).unwrap();
    assert_eq!(format!("{}{}", loc.origin().ascii_serialization(), loc.path()), "https://discord.com/oauth2/authorize");
    let q: HashMap<_, _> = loc.query_pairs().into_owned().collect();
    assert_eq!(q["code_challenge_method"], "S256");
    assert_eq!(q["scope"], "identify guilds.members.read");
    assert!(!q.contains_key("prompt"));
    let set = set_cookies(&res).join("\n");
    assert!(set.contains("HttpOnly") && set.contains("SameSite=Lax") && set.contains("Max-Age=600"), "{set}");

    let (_, _, res) = begin(&app, "?prompt=none").await;
    assert!(location(&res).contains("prompt=none"));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn callback_state_invalide_400(db: PgPool) {
    let app = app(&db, true, Some(vec![])).await;
    let (cookie, _, _) = begin(&app, "").await;
    assert_eq!(send(&app, "/auth/discord/callback?code=c", &cookie).await.status(), StatusCode::BAD_REQUEST);
    assert_eq!(send(&app, "/auth/discord/callback?code=c&state=autre", &cookie).await.status(), StatusCode::BAD_REQUEST);
    assert_eq!(send(&app, "/auth/discord/callback?code=c&state=x", "").await.status(), StatusCode::BAD_REQUEST);
}

/// Refus de Discord (400) et Discord injoignable (502) : deux pannes différentes, deux réponses.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn echange_du_code_refuse_ou_discord_injoignable(db: PgPool) {
    let refus = Router::new().route(
        "/oauth2/token",
        post(|| async { (StatusCode::UNAUTHORIZED, axum::Json(serde_json::json!({ "error": "invalid_client" }))) }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, refus).await.unwrap() });
    // Port 1 : connexion refusée.
    for (api, attendu) in
        [(format!("http://{addr}"), StatusCode::BAD_REQUEST), ("http://127.0.0.1:1".into(), StatusCode::BAD_GATEWAY)]
    {
        let mut state = AppState::new(db.clone(), config());
        state.discord_api = api;
        let res = login(&router(state), "").await;
        assert_eq!(res.status(), attendu);
        assert!(!set_cookies(&res).join("\n").contains("__session="));
    }
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn connexion_session_minimale_sans_jeton(db: PgPool) {
    let app = app(&db, true, Some(vec!["R_STAFF"])).await;
    let res = login(&app, "?returnTo=%2Fadmin").await;
    assert!(res.status().is_redirection());
    assert_eq!(location(&res), "/admin");
    let (id, username): (Uuid, String) =
        sqlx::query_as("select id, discord_username from users where discord_id = 'd42'").fetch_one(&db).await.unwrap();
    assert_eq!(username, "alice");
    let session = session_of(&res);
    assert_eq!((session.user_id, session.roles), (id, Roles { admin: false, staff: true }));
    assert!(!set_cookies(&res).join("\n").contains("ACCESS-TOKEN-DOUBLE"));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn return_to_externe_ignore(db: PgPool) {
    let app = app(&db, true, Some(vec![])).await;
    for bad in ["https%3A%2F%2Fevil.com", "%2F%2Fevil.com"] {
        assert_eq!(location(&login(&app, &format!("?returnTo={bad}")).await), "/");
    }
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn non_membre_connecte_sans_role(db: PgPool) {
    let app = app(&db, true, None).await;
    let res = login(&app, "").await;
    assert!(res.status().is_redirection());
    assert_eq!(session_of(&res).roles, Roles::default());
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn organisation_introuvable_500(db: PgPool) {
    let app = app(&db, false, Some(vec![])).await;
    let res = login(&app, "").await;
    assert_eq!(res.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert!(body(res).await.contains("organisation introuvable pour DISCORD_GUILD_ID"));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn refus_relecture_silencieuse_flux_interactif(db: PgPool) {
    let app = app(&db, true, None).await;
    let (cookie, state, _) = begin(&app, "?prompt=none&returnTo=%2Fadmin").await;
    let res = send(&app, &format!("/auth/discord/callback?error=interaction_required&state={state}"), &cookie).await;
    assert_eq!(location(&res), "/auth/discord?returnTo=%2Fadmin");
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn controle_de_role(db: PgPool) {
    let app = app(&db, true, None).await;
    let res = send(&app, "/admin", "").await;
    assert_eq!(location(&res), "/auth/discord?returnTo=%2Fadmin");

    let user: Uuid = sqlx::query_scalar("insert into users (discord_id, discord_username) values ('d1', 'alice') returning id")
        .fetch_one(&db)
        .await
        .unwrap();
    let now = jiff::Timestamp::now().as_millisecond();
    let cookie = |admin, staff, at| {
        format!(
            "__session={}",
            sign(&secrets(), &SessionData { user_id: user, roles: Roles { admin, staff }, roles_checked_at: at })
        )
    };

    let res = send(&app, "/admin", &cookie(false, false, now)).await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    assert!(!body(res).await.contains("alice"));
    let res = send(&app, "/admin", &cookie(false, true, now)).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert!(body(res).await.contains("Connecté en tant que alice"));
    // Rôles de plus de 12 h → relecture silencieuse.
    let res = send(&app, "/admin?x=1", &cookie(false, true, now - 13 * 3_600_000)).await;
    assert_eq!(location(&res), "/auth/discord?prompt=none&returnTo=%2Fadmin%3Fx%3D1");
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn logout_detruit_la_session(db: PgPool) {
    let app = app(&db, true, None).await;
    let res = app.clone().oneshot(Request::post("/auth/logout").body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(location(&res), "/");
    assert!(set_cookies(&res).join("\n").contains("__session=;"));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn pages_publiques(db: PgPool) {
    let app = app(&db, true, None).await;
    let res = send(&app, "/", "").await;
    assert_eq!(res.status(), StatusCode::OK);
    let html = body(res).await;
    assert!(html.contains(">Org</h1>") && html.contains("Aucune saison pour le moment.") && html.contains("Se connecter"));

    assert_eq!(html.matches("<h2").count(), 0);

    assert_eq!(send(&app, "/divisions/pas-un-uuid", "").await.status(), StatusCode::NOT_FOUND);
    let res = send(&app, &format!("/divisions/{}", Uuid::new_v4()), "").await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    assert!(body(res).await.contains("Division introuvable"));
}

/// `/healthz` (#40) : base à jour, migration manquante, base injoignable.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn healthz(db: PgPool) {
    let n = splat_db::MIGRATOR.iter().count();
    let json = |res: Response<Body>| async { serde_json::from_str::<serde_json::Value>(&body(res).await).unwrap() };
    let app = router(AppState::new(db.clone(), config()));
    let res = send(&app, "/healthz", "").await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        json(res).await,
        serde_json::json!({ "status": "ok", "version": "dev", "commit": "unknown", "database": "ok",
            "migrations": { "applied": n, "expected": n, "pending": 0 } })
    );

    sqlx::query("delete from _sqlx_migrations where version = (select max(version) from _sqlx_migrations)")
        .execute(&db)
        .await
        .unwrap();
    let res = send(&app, "/healthz", "").await;
    assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
    let v = json(res).await;
    assert_eq!(
        (v["status"].as_str(), v["database"].as_str(), v["migrations"]["pending"].as_u64()),
        (Some("degraded"), Some("ok"), Some(1))
    );

    // Port fermé : la sonde répond 503 sans paniquer.
    let down = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(500))
        .connect_lazy("postgres://x:x@127.0.0.1:1/x")
        .unwrap();
    let res = send(&router(AppState::new(down, config())), "/healthz", "").await;
    assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
    let v = json(res).await;
    assert_eq!((v["status"].as_str(), v["database"].as_str(), v["migrations"].is_null()), (Some("degraded"), Some("down"), true));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn classement_de_division(db: PgPool) {
    let app = app(&db, true, None).await;
    let org: Uuid = sqlx::query_scalar("select id from organizations").fetch_one(&db).await.unwrap();
    let league: Uuid = sqlx::query_scalar("insert into leagues (organization_id, name) values ($1, 'L') returning id")
        .bind(org)
        .fetch_one(&db)
        .await
        .unwrap();
    let season: Uuid = sqlx::query_scalar("insert into seasons (organization_id, league_id, name, first_monday, status) values ($1, $2, 'Saison 1', '2027-01-04', 'running') returning id")
        .bind(org)
        .bind(league)
        .fetch_one(&db)
        .await
        .unwrap();
    let div: Uuid = sqlx::query_scalar(
        "insert into divisions (organization_id, season_id, rank, name) values ($1, $2, 1, 'Division 1') returning id",
    )
    .bind(org)
    .bind(season)
    .fetch_one(&db)
    .await
    .unwrap();
    for name in ["Alpha", "Bravo"] {
        let t: Uuid = sqlx::query_scalar("insert into teams (organization_id, name) values ($1, $2) returning id")
            .bind(org)
            .bind(name)
            .fetch_one(&db)
            .await
            .unwrap();
        sqlx::query("insert into season_teams (organization_id, season_id, team_id, division_id) values ($1, $2, $3, $4)")
            .bind(org)
            .bind(season)
            .bind(t)
            .bind(div)
            .execute(&db)
            .await
            .unwrap();
    }
    let html = body(send(&app, "/saisons", "").await).await;
    assert!(html.contains(&format!("href=\"/divisions/{div}\"")));
    let html = body(send(&app, &format!("/divisions/{div}"), "").await).await;
    for expected in [
        ">Division 1</h1>",
        "Saison 1",
        "<a href=\"/\">Accueil</a>",
        "aria-label=\"1er\"",
        "aria-label=\"Fil d'Ariane\"",
        "<th scope=\"col\">Manches gagnées</th>",
        ">Alpha</a></td>",
        ">Bravo</a></td>",
    ] {
        assert!(html.contains(expected), "{expected} absent de {html}");
    }
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn theme_depuis_le_cookie(db: PgPool) {
    let app = app(&db, true, None).await;
    // 404 : page d'erreur rendue sans erreur, thème du cookie pris en compte.
    let res = send(&app, "/inconnu", "theme=light").await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    assert!(body(res).await.contains(r#"<html lang="fr" data-theme="light">"#));
    for cookie in ["", "theme=neon", "a=1"] {
        let res = send(&app, "/inconnu", cookie).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
        assert!(!body(res).await.contains("data-theme"), "{cookie}");
    }
    let page = body(send(&app, "/", "a=1; theme=dark").await).await;
    assert!(page.contains(r#"<html lang="fr" data-theme="dark">"#));
    assert!(page.contains(r#"aria-label="Changer de thème (clair / sombre)""#));
    assert!(!page.contains("<script") && !page.contains("fonts.g"));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn post_theme_pose_le_cookie_et_redirige(db: PgPool) {
    let app = app(&db, false, None).await;
    let post = |form: &'static str| {
        let req =
            Request::post("/theme").header("content-type", "application/x-www-form-urlencoded").body(Body::from(form)).unwrap();
        app.clone().oneshot(req)
    };
    let res = post("theme=light&next=%2Fdivisions%2F1%3Fx%3D2").await.unwrap();
    assert!(res.status().is_redirection());
    assert_eq!(location(&res), "/divisions/1?x=2");
    let c = set_cookies(&res).join("");
    assert!(
        c.starts_with("theme=light;") && c.contains("Path=/") && c.contains("Max-Age=31536000") && c.contains("SameSite=Lax"),
        "{c}"
    );
    // Adresse externe ignorée, valeur inconnue : pas de cookie.
    let res = post("theme=dark&next=https%3A%2F%2Fevil.com").await.unwrap();
    assert_eq!(location(&res), "/");
    assert!(set_cookies(&res)[0].starts_with("theme=dark;"));
    let res = post("theme=neon&next=%2F%2Fevil.com").await.unwrap();
    assert_eq!(location(&res), "/");
    assert!(set_cookies(&res).is_empty());
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn images_des_cartes_servies(db: PgPool) {
    let app = app(&db, false, None).await;
    for stage in splat_core::splatoon::STAGES {
        let res = send(&app, &splat_web::ui::stage_image_url(stage.id), "").await;
        assert_eq!(res.status(), StatusCode::OK, "{}", stage.id);
        assert_eq!(res.headers()["content-type"], "image/png");
        assert!(res.headers()["cache-control"].to_str().unwrap().contains("max-age=31536000"));
        assert_eq!(&res.into_body().collect().await.unwrap().to_bytes()[..8], b"\x89PNG\r\n\x1a\n");
    }
    for uri in [
        "/img/stages/inconnue.png",
        "/img/stages/urchin-underpass",
        "/img/stages/SOURCE.md",
        "/img/stages/..%2Fapple-touch-icon-180x180.png",
    ] {
        assert_eq!(send(&app, uri, "").await.status(), StatusCode::NOT_FOUND, "{uri}");
    }
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn polices_et_css_servis(db: PgPool) {
    let app = app(&db, false, None).await;
    for f in
        ["barlow/barlow-400-latin.woff2", "barlow/barlow-700-latin-ext.woff2", "big-shoulders/big-shoulders-display-latin.woff2"]
    {
        let res = send(&app, &format!("/fonts/{f}"), "").await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()["content-type"], "font/woff2");
        assert!(res.headers()["cache-control"].to_str().unwrap().contains("immutable"));
        assert_eq!(&res.into_body().collect().await.unwrap().to_bytes()[..4], b"wOF2");
    }
    assert_eq!(send(&app, "/fonts/barlow/../x.woff2", "").await.status(), StatusCode::NOT_FOUND);
    assert_eq!(send(&app, "/fonts/barlow/inconnu.woff2", "").await.status(), StatusCode::NOT_FOUND);
    let res = send(&app, "/app.css", "").await;
    assert_eq!(res.headers()["content-type"], "text/css; charset=utf-8");
    let css = body(res).await;
    for needle in ["#4c1d9c", "[data-theme=\"light\"]", ":root:not([data-theme])", "font-display: swap", "prefers-reduced-motion"]
    {
        assert!(css.contains(needle), "{needle}");
    }
    assert!(!css.contains("googleapis") && !css.contains("gstatic"));
}

/// Insère un utilisateur et renvoie le cookie de session (rôles à jour) correspondant.
async fn session_cookie(db: &PgPool, staff: bool) -> String {
    let name = if staff { "bob" } else { "alice" };
    let user: Uuid = sqlx::query_scalar("insert into users (discord_id, discord_username) values ($1, $1) returning id")
        .bind(name)
        .fetch_one(db)
        .await
        .unwrap();
    let data = SessionData {
        user_id: user,
        roles: Roles { admin: false, staff },
        roles_checked_at: jiff::Timestamp::now().as_millisecond(),
    };
    format!("__session={}", sign(&secrets(), &data))
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn barre_du_haut_selon_le_visiteur(db: PgPool) {
    let app = app(&db, true, None).await;
    // Visiteur
    let html = body(send(&app, "/", "").await).await;
    assert!(html.contains("Se connecter") && !html.contains("Se déconnecter") && !html.contains("href=\"/admin\""));
    // Connecté sans rôle
    let cookie = session_cookie(&db, false).await;
    let html = body(send(&app, "/", &cookie).await).await;
    assert!(
        html.contains("alice")
            && html.contains("Ma page publique")
            && html.contains("Se déconnecter")
            && !html.contains("href=\"/admin\"")
    );
    // Staff
    let cookie = session_cookie(&db, true).await;
    let html = body(send(&app, "/", &cookie).await).await;
    assert!(html.contains("href=\"/admin\""));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn gabarit_accessible_et_liens_externes(db: PgPool) {
    let app = app(&db, true, None).await;
    let html = body(send(&app, "/", "").await).await;
    // Repères : lien d'évitement, bandeau, navigation, contenu, pied de page.
    for needle in [
        "class=\"skip-link\" href=\"#contenu\"",
        "<header class=\"topbar\">",
        "<nav class=\"topbar-nav",
        "<main id=\"contenu\"",
        "<footer class=\"footer\">",
        "<details class=\"topbar-menu\">",
        "rel=\"apple-touch-icon\"",
        "non affilié à Nintendo",
    ] {
        assert!(html.contains(needle), "{needle}");
    }
    // Titre par défaut (pages sans bloc `title`).
    assert!(body(send(&app, "/inconnu", "").await).await.contains("<title>Splatoon Baguette League</title>"));
    // Discord et X : nouvel onglet, sans fuite du référent.
    for href in ["https://discord.gg/SJgnEYQwcV", "https://x.com/sbaguetteleague"] {
        let link = html.split("<a ").find(|a| a.contains(href)).unwrap();
        assert!(link.contains("target=\"_blank\"") && link.contains("rel=\"noopener noreferrer\""), "{href}");
    }
    // Page courante.
    assert!(html.contains("<a href=\"/\" aria-current=\"page\">Accueil</a>"));
    let cookie = session_cookie(&db, true).await;
    let html = body(send(&app, "/admin", &cookie).await).await;
    assert!(html.contains("<a href=\"/admin\" aria-current=\"page\">Admin</a>") && !html.contains("<a href=\"/\" aria-current"));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn page_erreur_404(db: PgPool) {
    let app = app(&db, true, None).await;
    let res = send(&app, "/n-existe-pas", "").await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    let html = body(res).await;
    assert!(html.contains("<h1>Page introuvable</h1>") && html.contains("<a href=\"/\">Retour à l'accueil</a>"));
    assert!(html.contains("<footer"));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn fichiers_statiques_identiques(db: PgPool) {
    let app = app(&db, false, None).await;
    for (url, file) in
        [("/img/apple-touch-icon-180x180.png", "assets/img/apple-touch-icon-180x180.png"), ("/favicon.ico", "assets/favicon.ico")]
    {
        let res = send(&app, url, "").await;
        assert_eq!(res.status(), StatusCode::OK, "{url}");
        let served = res.into_body().collect().await.unwrap().to_bytes();
        let on_disk = std::fs::read(format!("{}/{file}", env!("CARGO_MANIFEST_DIR"))).unwrap();
        assert_eq!(served.as_ref(), on_disk.as_slice(), "{url}");
    }
    assert_eq!(send(&app, "/img/inconnu.png", "").await.status(), StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn anciennes_adresses_redirigees_en_301(db: PgPool) {
    let app = app(&db, true, None).await;
    let org: Uuid = sqlx::query_scalar("select id from organizations").fetch_one(&db).await.unwrap();
    let ids: Vec<(&str, Uuid)> = ["season", "division", "team", "user"].into_iter().map(|e| (e, Uuid::new_v4())).collect();
    for (entity, new_id) in &ids {
        sqlx::query("insert into legacy_ids (organization_id, entity, legacy_id, new_id) values ($1, $2, 12, $3)")
            .bind(org)
            .bind(entity)
            .bind(new_id)
            .execute(&db)
            .await
            .unwrap();
    }
    let cases = [
        ("/home".to_string(), "/".to_string()),
        ("/seasons".into(), "/saisons".into()),
        ("/events".into(), "/saisons".into()),
        ("/season/12?x=1".to_string(), format!("/saisons/{}", ids[0].1)),
        ("/event/3".into(), "/saisons".into()),
        ("/division/12".into(), format!("/divisions/{}", ids[1].1)),
        ("/teams".into(), "/equipes".into()),
        ("/team/12".into(), format!("/equipes/{}", ids[2].1)),
        ("/player/12".into(), format!("/joueurs/{}", ids[3].1)),
    ];
    for (from, to) in cases {
        let res = send(&app, &from, "").await;
        assert_eq!((res.status(), location(&res)), (StatusCode::MOVED_PERMANENTLY, to.as_str()), "{from}");
    }
    for bad in ["/team/abc", "/team/999", "/season/999", "/division/999", "/player/999", "/event/abc"] {
        assert_eq!(send(&app, bad, "").await.status(), StatusCode::NOT_FOUND, "{bad}");
    }
}

/// L'ancien site était une PWA : sans ce script, son service worker continue de servir l'ancien accueil depuis le cache.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn ancien_service_worker_neutralise(db: PgPool) {
    let app = app(&db, true, None).await;
    let res = send(&app, "/sw.js", "").await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "text/javascript; charset=utf-8");
    assert_eq!(res.headers()["cache-control"], "no-cache");
    assert!(body(res).await.contains("registration.unregister()"));
}

/// Utilisateur connecté (cookie de session valide, rôles vides).
async fn alice(db: &PgPool) -> (Uuid, String) {
    let id: Uuid = sqlx::query_scalar("insert into users (discord_id, discord_username) values ('d1', 'alice') returning id")
        .fetch_one(db)
        .await
        .unwrap();
    let data = SessionData { user_id: id, roles: Roles::default(), roles_checked_at: jiff::Timestamp::now().as_millisecond() };
    (id, format!("__session={}", sign(&secrets(), &data)))
}

async fn post_form(app: &Router, uri: &str, cookie: &str, form: &str) -> Response<Body> {
    let req = Request::post(uri)
        .header("cookie", cookie)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from(form.to_string()))
        .unwrap();
    app.clone().oneshot(req).await.unwrap()
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn moi_exige_une_session(db: PgPool) {
    let app = app(&db, true, None).await;
    assert_eq!(location(&send(&app, "/moi", "").await), "/auth/discord?returnTo=%2Fmoi");
    assert_eq!(location(&post_form(&app, "/moi", "", "in_game_name=Ink%231234").await), "/auth/discord?returnTo=%2Fmoi");
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn moi_rendu_et_bandeau(db: PgPool) {
    let app = app(&db, true, None).await;
    let (id, cookie) = alice(&db).await;
    let html = body(send(&app, "/moi", &cookie).await).await;
    for expected in [
        "Mon espace",
        "non déclaré",
        "nom#1234",
        "Déclare ton pseudo en jeu pour rejoindre une équipe",
        "href=\"/moi\">Mon espace",
        &format!("href=\"/joueurs/{id}\""),
    ] {
        assert!(html.contains(expected), "{expected} absent de {html}");
    }
    // Le bandeau disparaît une fois le pseudo déclaré.
    post_form(&app, "/moi", &cookie, "in_game_name=Ink%231234").await;
    let html = body(send(&app, "/", &cookie).await).await;
    assert!(!html.contains("Déclare ton pseudo"));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn moi_declaration_valide_puis_inchangee(db: PgPool) {
    let app = app(&db, true, None).await;
    let (id, cookie) = alice(&db).await;
    let res = post_form(&app, "/moi", &cookie, "in_game_name=+Ink%231234+").await;
    assert_eq!(res.status(), StatusCode::OK);
    let html = body(res).await;
    assert!(html.contains("Pseudo en jeu enregistré.") && html.contains("<strong>Ink#1234</strong> depuis"), "{html}");
    assert_eq!(
        sqlx::query_scalar::<_, String>("select name from in_game_names where user_id = $1")
            .bind(id)
            .fetch_one(&db)
            .await
            .unwrap(),
        "Ink#1234"
    );

    let html = body(post_form(&app, "/moi", &cookie, "in_game_name=Ink%231234").await).await;
    assert!(html.contains("Pseudo en jeu inchangé."));
    let n: i64 = sqlx::query_scalar("select count(*) from in_game_names").fetch_one(&db).await.unwrap();
    assert_eq!(n, 1);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn moi_format_invalide(db: PgPool) {
    let app = app(&db, true, None).await;
    let (_, cookie) = alice(&db).await;
    let res = post_form(&app, "/moi", &cookie, "in_game_name=Ink1234").await;
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = body(res).await;
    assert!(
        html.contains("Pseudo en jeu invalide.")
            && html.contains("value=\"Ink1234\"")
            && html.contains("aria-describedby=\"in_game_name_help in_game_name_error\""),
        "{html}"
    );
    let n: i64 = sqlx::query_scalar("select count(*) from in_game_names").fetch_one(&db).await.unwrap();
    assert_eq!(n, 0);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn moi_return_to(db: PgPool) {
    let app = app(&db, true, None).await;
    let (_, cookie) = alice(&db).await;
    let html = body(send(&app, "/moi?returnTo=%2Finvitations%2Fabc", &cookie).await).await;
    assert!(html.contains("name=\"returnTo\" value=\"/invitations/abc\""));
    let res = post_form(&app, "/moi", &cookie, "in_game_name=Ink%231234&returnTo=%2Finvitations%2Fabc").await;
    assert_eq!(location(&res), "/invitations/abc");
    // Cible absolue ou protocol-relative : ignorée, on reste sur /moi.
    for bad in ["https%3A%2F%2Fevil.com", "%2F%2Fevil.com"] {
        let res = post_form(&app, "/moi", &cookie, &format!("in_game_name=Zed%235678&returnTo={bad}")).await;
        assert_eq!(res.status(), StatusCode::OK);
    }
    let html = body(send(&app, "/moi?returnTo=https%3A%2F%2Fevil.com", &cookie).await).await;
    // (le formulaire de bascule de thème reprend l'URL courante dans `next`, assaini côté serveur)
    assert!(!html.contains("name=\"returnTo\""));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn accueil_une_section_par_saison(db: PgPool) {
    let app = app(&db, true, None).await;
    let html = body(send(&app, "/", "").await).await;
    assert!(html.contains("class=\"empty-state\"") && !html.contains("<h2"));
    let org: Uuid = sqlx::query_scalar("select id from organizations").fetch_one(&db).await.unwrap();
    let league: Uuid = sqlx::query_scalar("insert into leagues (organization_id, name) values ($1, 'L') returning id")
        .bind(org)
        .fetch_one(&db)
        .await
        .unwrap();
    for (name, status, monday) in [("Saison A", "running", "2027-01-04"), ("Saison B", "registration", "2027-06-07")] {
        sqlx::query("insert into seasons (organization_id, league_id, name, first_monday, status) values ($1, $2, $3, $4::date, $5::season_status)")
            .bind(org)
            .bind(league)
            .bind(name)
            .bind(monday)
            .bind(status)
            .execute(&db)
            .await
            .unwrap();
    }
    let html = body(send(&app, "/", "").await).await;
    assert_eq!(html.matches("<h2").count(), 2, "{html}");
    assert!(html.contains("class=\"card ") && html.contains("Aucune équipe inscrite pour l'instant."));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn pages_legales_publiques_et_liees_au_pied_de_page(db: PgPool) {
    let app = app(&db, true, None).await;
    let home = body(send(&app, "/", "").await).await;
    for (path, needles) in [
        ("/mentions-legales", ["naova", "IONOS SARL"]),
        // Chaque cookie posé par le site doit être cité.
        ("/confidentialite", ["__session", "__oauth"]),
        ("/confidentialite", ["<code>theme</code>", "CNIL"]),
        ("/conditions-utilisation", ["id=\"signalement\"", "Modération"]),
    ] {
        assert!(home.contains(&format!("href=\"{path}\"")), "{path}");
        let res = send(&app, path, "").await;
        assert_eq!(res.status(), StatusCode::OK, "{path}");
        let html = body(res).await;
        assert!(html.contains("mailto:contact@baguette-league.eu"), "{path}");
        for n in needles {
            assert!(html.contains(n), "{path} : {n}");
        }
    }
}
