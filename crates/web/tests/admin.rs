//! Back-office `/admin` : autorisation, rendu, actions. Base jetable, pas d'appel Discord.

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
    org: Uuid,
}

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
    let org: Uuid =
        sqlx::query_scalar("insert into organizations (discord_guild_id, name) values ('guild1', 'Org') returning id")
            .fetch_one(&db)
            .await
            .unwrap();
    let user: Uuid = sqlx::query_scalar("insert into users (discord_id, discord_username) values ('d1', 'alice') returning id")
        .fetch_one(&db)
        .await
        .unwrap();
    let now = jiff::Timestamp::now().as_millisecond();
    let cookie = |admin, staff| {
        let s = SessionData { user_id: user, roles: Roles { admin, staff }, roles_checked_at: now };
        format!("__session={}", sign(&["test-secret".to_string()], &s))
    };
    let app = router(AppState::new(db.clone(), Config::parse(&env).unwrap()));
    Ctx { app, db, admin: cookie(true, true), staff: cookie(false, true), org }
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

    /// Ligue, saison (brouillon) et division.
    async fn season(&self, divisions: &[&str]) -> (Uuid, Vec<Uuid>) {
        let league: Uuid = sqlx::query_scalar("insert into leagues (organization_id, name) values ($1, 'L') returning id")
            .bind(self.org)
            .fetch_one(&self.db)
            .await
            .unwrap();
        let season: Uuid = sqlx::query_scalar(
            "insert into seasons (organization_id, league_id, name, first_monday) values ($1, $2, 'Saison 1', '2027-01-04') returning id",
        )
        .bind(self.org)
        .bind(league)
        .fetch_one(&self.db)
        .await
        .unwrap();
        let mut ids = vec![];
        for (i, name) in divisions.iter().enumerate() {
            let id: Uuid = sqlx::query_scalar(
                "insert into divisions (organization_id, season_id, rank, name) values ($1, $2, $3, $4) returning id",
            )
            .bind(self.org)
            .bind(season)
            .bind(i as i32 + 1)
            .bind(name)
            .fetch_one(&self.db)
            .await
            .unwrap();
            ids.push(id);
        }
        (season, ids)
    }

    async fn count(&self, table: &str) -> i64 {
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!("select count(*) from {table}"))).fetch_one(&self.db).await.unwrap()
    }

    async fn team(&self, division: Uuid, name: &str) {
        let (team, season): (Uuid, Uuid) = {
            let season: Uuid = sqlx::query_scalar("select season_id from divisions where id = $1")
                .bind(division)
                .fetch_one(&self.db)
                .await
                .unwrap();
            let team: Uuid = sqlx::query_scalar("insert into teams (organization_id, name) values ($1, $2) returning id")
                .bind(self.org)
                .bind(name)
                .fetch_one(&self.db)
                .await
                .unwrap();
            (team, season)
        };
        sqlx::query("insert into season_teams (organization_id, season_id, team_id, division_id) values ($1, $2, $3, $4)")
            .bind(self.org)
            .bind(season)
            .bind(team)
            .bind(division)
            .bind(name)
            .execute(&self.db)
            .await
            .unwrap();
    }
}

impl Ctx {
    /// Équipe inscrite (division facultative) avec `players` joueurs actifs ; renvoie l'id de `season_teams`.
    async fn registered(&self, season: Uuid, name: &str, division: Option<Uuid>, players: usize) -> Uuid {
        let team: Uuid = sqlx::query_scalar("insert into teams (organization_id, name) values ($1, $2) returning id")
            .bind(self.org)
            .bind(name)
            .fetch_one(&self.db)
            .await
            .unwrap();
        let st: Uuid = sqlx::query_scalar(
            "insert into season_teams (organization_id, season_id, team_id, division_id) values ($1, $2, $3, $4) returning id",
        )
        .bind(self.org)
        .bind(season)
        .bind(team)
        .bind(division)
        .fetch_one(&self.db)
        .await
        .unwrap();
        for i in 0..players {
            let user: Uuid = sqlx::query_scalar("insert into users (discord_id, discord_username) values ($1, $1) returning id")
                .bind(format!("{name}-{i}"))
                .fetch_one(&self.db)
                .await
                .unwrap();
            sqlx::query(
                "insert into roster_entries (organization_id, season_id, season_team_id, user_id) values ($1, $2, $3, $4)",
            )
            .bind(self.org)
            .bind(season)
            .bind(st)
            .bind(user)
            .execute(&self.db)
            .await
            .unwrap();
        }
        st
    }

    async fn set_status(&self, season: Uuid, status: &str) {
        sqlx::query("update seasons set status = $2::season_status where id = $1")
            .bind(season)
            .bind(status)
            .execute(&self.db)
            .await
            .unwrap();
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
async fn acces_staff_et_admin(db: PgPool) {
    let c = setup(db).await;
    let (season, divs) = c.season(&["D1"]).await;
    assert_eq!(c.get("/admin", &c.staff).await.0, StatusCode::OK);
    assert_eq!(c.get("/admin", &c.admin).await.0, StatusCode::OK);
    assert_eq!(c.get("/admin", "").await.0, StatusCode::SEE_OTHER);

    let s = format!("/admin/saisons/{season}");
    let d = format!("{s}/divisions/{}", divs[0]);
    for uri in ["/admin/organisation", "/admin/saisons", &s] {
        assert_eq!(c.get(uri, &c.staff).await.0, StatusCode::FORBIDDEN, "GET {uri}");
        assert_eq!(c.get(uri, "").await.0, StatusCode::SEE_OTHER, "GET {uri}");
        assert_eq!(c.get(uri, &c.admin).await.0, StatusCode::OK, "GET {uri}");
    }
    for uri in [
        "/admin/organisation".to_string(),
        "/admin/saisons".into(),
        "/admin/saisons/ligues".into(),
        format!("{s}/statut"),
        format!("{s}/divisions"),
        format!("{d}/generer"),
        format!("{d}/effacer"),
        format!("{d}/supprimer"),
        format!("{d}/modifier"),
        format!("{d}/referents"),
    ] {
        assert_eq!(c.post(&uri, &c.staff, "").await.0, StatusCode::FORBIDDEN, "POST {uri}");
        assert_eq!(c.post(&uri, "", "").await.0, StatusCode::SEE_OTHER, "POST {uri}");
    }
    assert_eq!(c.count("leagues").await, 1);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn reglages_de_l_organisation(db: PgPool) {
    let c = setup(db).await;
    let (st, html) = c.get("/admin/organisation", &c.admin).await;
    assert_eq!(st, StatusCode::OK);
    assert!(html.contains("Europe/Paris") && html.contains("Mode développeur"));

    let ok =
        "name=Nouvelle+Org&timezone=Europe%2FParis&pickban_timeout_sec=90&admin_role_id=123&staff_role_id=&staff_channel_id=456";
    assert_eq!(c.post("/admin/organisation", &c.admin, ok).await, (StatusCode::SEE_OTHER, "/admin/organisation?saved=1".into()));
    let (name, to, admin, staff): (String, i32, Option<String>, Option<String>) =
        sqlx::query_as("select name, pickban_timeout_sec, admin_role_id, staff_role_id from organizations")
            .fetch_one(&c.db)
            .await
            .unwrap();
    assert_eq!((name.as_str(), to, admin.as_deref(), staff), ("Nouvelle Org", 90, Some("123"), None));

    let bad = "name=X&timezone=Europe%2FParis&pickban_timeout_sec=5&admin_role_id=&staff_role_id=&staff_channel_id=";
    let (st, html) = c.post("/admin/organisation", &c.admin, bad).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(html.contains("pickbanTimeoutSec"));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn creation_de_saison(db: PgPool) {
    let c = setup(db).await;
    let (st, html) = c.get("/admin/saisons", &c.admin).await;
    assert!(st.is_success() && html.contains("Aucune ligue") && !html.contains("Créer une saison"));
    assert_eq!(c.post("/admin/saisons/ligues", &c.admin, "name=Ligue").await.0, StatusCode::SEE_OTHER);
    let league: Uuid = sqlx::query_scalar("select id from leagues").fetch_one(&c.db).await.unwrap();

    // 2027-01-05 est un mardi : erreur affichée, rien d'écrit.
    let form = |date: &str| format!("league_id={league}&name=S1&first_monday={date}&catchup_weeks=1");
    let (st, html) = c.post("/admin/saisons", &c.admin, &form("2027-01-05")).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(html.contains("la date doit être un lundi") && html.contains(r#"value="S1""#));
    assert_eq!(c.count("seasons").await, 0);

    let (st, loc) = c.post("/admin/saisons", &c.admin, &form("2027-01-04")).await;
    assert_eq!(st, StatusCode::SEE_OTHER);
    assert_eq!(c.count("seasons").await, 1);
    let (st, html) = c.get(&loc, &c.admin).await;
    assert!(st.is_success() && html.contains("Brouillon") && html.contains("Ouvrir les inscriptions"));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn rendu_saison_avec_deux_divisions(db: PgPool) {
    let c = setup(db).await;
    let (season, divs) = c.season(&["Alpha", "Beta"]).await;
    for t in ["A", "B", "C"] {
        c.team(divs[0], t).await;
    }
    let base = format!("/admin/saisons/{season}");
    assert_eq!(c.post(&format!("{base}/divisions/{}/generer", divs[0]), &c.admin, "").await.0, StatusCode::SEE_OTHER);

    let (st, html) = c.get(&base, &c.admin).await;
    assert_eq!(st, StatusCode::OK);
    assert!(html.contains("Alpha") && html.contains("Beta"));
    assert!(html.contains("calendrier généré") && html.contains("sans calendrier"));
    assert_eq!(html.matches("Effacer le calendrier").count(), 1);
    assert_eq!(html.matches("Générer le calendrier").count(), 1);
    assert!(html.contains("/placement") && html.contains("/semaines"));

    // Saison inconnue ou division d'une autre saison : 404.
    assert_eq!(c.get(&format!("/admin/saisons/{}", Uuid::new_v4()), &c.admin).await.0, StatusCode::NOT_FOUND);
    assert_eq!(c.get("/admin/saisons/nope", &c.admin).await.0, StatusCode::NOT_FOUND);
    let (other, _) = c.season(&[]).await;
    let uri = format!("/admin/saisons/{other}/divisions/{}/generer", divs[0]);
    assert_eq!(c.post(&uri, &c.admin, "").await.0, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn generation_puis_effacement_du_calendrier(db: PgPool) {
    let c = setup(db).await;
    let (season, divs) = c.season(&["Alpha", "Beta"]).await;
    c.team(divs[0], "A").await;
    c.team(divs[0], "B").await;
    c.team(divs[1], "Seule").await;
    let base = format!("/admin/saisons/{season}/divisions");

    // Pas assez d'équipes : motif affiché dans la carte de la division, rien d'écrit.
    let (st, html) = c.post(&format!("{base}/{}/generer", divs[1]), &c.admin, "").await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(html.contains("la division a 1 équipe(s), il en faut au moins 2"));
    assert_eq!(c.count("weeks").await, 0);

    let generate = format!("{base}/{}/generer", divs[0]);
    assert_eq!(c.post(&generate, &c.admin, "").await.0, StatusCode::SEE_OTHER);
    assert_eq!((c.count("matches").await, c.count("weeks").await > 0), (1, true));
    let (st, html) = c.post(&generate, &c.admin, "").await;
    assert!(st == StatusCode::BAD_REQUEST && html.contains("déjà un calendrier"));

    // Effacement : confirmation obligatoire côté serveur.
    let clear = format!("{base}/{}/effacer", divs[0]);
    let (st, html) = c.post(&clear, &c.admin, "").await;
    assert!(st == StatusCode::BAD_REQUEST && html.contains("confirmation"));
    assert_eq!(c.count("matches").await, 1);
    assert_eq!(c.post(&clear, &c.admin, "confirm=1").await.0, StatusCode::SEE_OTHER);
    assert_eq!((c.count("matches").await, c.count("weeks").await), (0, 0));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn statut_divisions_et_referents(db: PgPool) {
    let c = setup(db).await;
    let (season, _) = c.season(&[]).await;
    let base = format!("/admin/saisons/{season}");

    // Transition refusée : motif du service affiché tel quel.
    let (st, html) = c.post(&format!("{base}/statut"), &c.admin, "to=running").await;
    assert!(st == StatusCode::BAD_REQUEST && html.contains("transition de statut interdite"));
    assert_eq!(c.post(&format!("{base}/statut"), &c.admin, "to=registration").await.0, StatusCode::SEE_OTHER);
    let (st, html) = c.post(&format!("{base}/statut"), &c.admin, "to=running").await;
    assert!(st == StatusCode::BAD_REQUEST && html.contains("saison pas prête"));
    assert_eq!(c.post(&format!("{base}/statut"), &c.admin, "to=nimporte").await.0, StatusCode::BAD_REQUEST);

    // Divisions : création, rang pris, renommage, suppression.
    assert_eq!(c.post(&format!("{base}/divisions"), &c.admin, "name=Alpha&rank=1").await.0, StatusCode::SEE_OTHER);
    let (st, html) = c.post(&format!("{base}/divisions"), &c.admin, "name=Beta&rank=1").await;
    assert!(st == StatusCode::BAD_REQUEST && html.contains("rang déjà pris"));
    let (st, html) = c.post(&format!("{base}/divisions"), &c.admin, "name=Beta&rank=abc").await;
    assert!(st == StatusCode::BAD_REQUEST && html.contains("entier"));
    let div: Uuid = sqlx::query_scalar("select id from divisions").fetch_one(&c.db).await.unwrap();
    let d = format!("{base}/divisions/{div}");
    assert_eq!(c.post(&format!("{d}/modifier"), &c.admin, "name=Gamma&rank=2").await.0, StatusCode::SEE_OTHER);
    let (name, rank): (String, i32) = sqlx::query_as("select name, rank from divisions").fetch_one(&c.db).await.unwrap();
    assert_eq!((name.as_str(), rank), ("Gamma", 2));

    // Référents : recherche, ajout, retrait.
    let bob: Uuid = sqlx::query_scalar("insert into users (discord_id, discord_username) values ('d2', 'bobby') returning id")
        .fetch_one(&c.db)
        .await
        .unwrap();
    let (_, html) = c.get(&format!("{base}?division={div}&q=bob"), &c.admin).await;
    assert!(html.contains("bobby") && html.contains("Ajouter"));
    assert_eq!(c.post(&format!("{d}/referents"), &c.admin, &format!("op=ajouter&user_id={bob}")).await.0, StatusCode::SEE_OTHER);
    let (_, html) = c.get(&base, &c.admin).await;
    assert!(html.contains("bobby") && html.contains("Retirer"));
    assert_eq!(c.post(&format!("{d}/referents"), &c.admin, &format!("op=retirer&user_id={bob}")).await.0, StatusCode::SEE_OTHER);
    assert_eq!(c.count("division_staff").await, 0);

    assert_eq!(c.post(&format!("{d}/supprimer"), &c.admin, "").await.0, StatusCode::SEE_OTHER);
    assert_eq!(c.count("divisions").await, 0);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn placement_acces_et_rendu(db: PgPool) {
    let c = setup(db).await;
    let (season, divs) = c.season(&["Alpha", "Beta"]).await;
    c.registered(season, "Placée", Some(divs[0]), 4).await;
    c.registered(season, "AttendNom", None, 5).await;
    c.registered(season, "Petite", None, 3).await;
    let uri = format!("/admin/saisons/{season}/placement");

    assert_eq!(c.get(&uri, &c.staff).await.0, StatusCode::FORBIDDEN);
    assert_eq!(c.get(&uri, "").await.0, StatusCode::SEE_OTHER);
    assert_eq!(c.post(&uri, &c.staff, "").await.0, StatusCode::FORBIDDEN);
    assert_eq!(c.post(&uri, "", "").await.0, StatusCode::SEE_OTHER);
    assert_eq!(c.get(&format!("/admin/saisons/{}/placement", Uuid::new_v4()), &c.admin).await.0, StatusCode::NOT_FOUND);

    let (st, html) = c.get(&uri, &c.admin).await;
    assert_eq!(st, StatusCode::OK);
    assert!(html.contains("1. Alpha") && html.contains("2. Beta") && html.contains("À placer"));
    assert!(html.contains("Placée") && html.contains("AttendNom") && html.contains("Petite"));
    assert_eq!(html.matches("<select").count(), 3);
    assert_eq!(html.matches("placement-small").count(), 1);
    assert!(html.contains("Enregistrer le placement"));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn placement_action(db: PgPool) {
    let c = setup(db).await;
    let (season, divs) = c.season(&["Alpha", "Beta"]).await;
    let ok = c.registered(season, "Prête", None, 4).await;
    let small = c.registered(season, "Petite", None, 3).await;
    let uri = format!("/admin/saisons/{season}/placement");
    let division_of = |st: Uuid| {
        let db = c.db.clone();
        async move {
            sqlx::query_scalar::<_, Option<Uuid>>("select division_id from season_teams where id = $1")
                .bind(st)
                .fetch_one(&db)
                .await
                .unwrap()
        }
    };

    // Saison en brouillon : refus du service affiché.
    let form = format!("team_{ok}={}&team_{small}=", divs[0]);
    let (st, html) = c.post(&uri, &c.admin, &form).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(html.contains("interdit cette modification"));

    c.set_status(season, "registration").await;
    // Roster trop petit : rien n'est écrit, même pour l'équipe valide.
    let form = format!("team_{ok}={}&team_{small}={}", divs[0], divs[0]);
    let (st, html) = c.post(&uri, &c.admin, &form).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(html.contains("« Petite » n&#39;a que 3 joueur(s)") || html.contains("« Petite » n'a que 3 joueur(s)"));
    assert_eq!((division_of(ok).await, division_of(small).await), (None, None));

    // Placement accepté.
    let (st, loc) = c.post(&uri, &c.admin, &format!("team_{ok}={}&team_{small}=", divs[1])).await;
    assert_eq!((st, loc.as_str()), (StatusCode::SEE_OTHER, format!("{uri}?saved=1").as_str()));
    assert_eq!(division_of(ok).await, Some(divs[1]));
    assert!(c.get(&format!("{uri}?saved=1"), &c.admin).await.1.contains("Placement enregistré"));

    // Division avec calendrier : lecture seule et refus côté serveur.
    c.registered(season, "Deuxième", Some(divs[1]), 4).await;
    assert_eq!(
        c.post(&format!("/admin/saisons/{season}/divisions/{}/generer", divs[1]), &c.admin, "").await.0,
        StatusCode::SEE_OTHER
    );
    let (_, html) = c.get(&uri, &c.admin).await;
    assert!(html.contains("lecture seule"));
    assert_eq!(html.matches("<select").count(), 1); // seule « Petite » reste placable
    assert!(!html.contains(&format!(r#"value="{}""#, divs[1])));
    let (st, html) = c.post(&uri, &c.admin, &format!("team_{small}={}", divs[1])).await;
    assert!(st == StatusCode::BAD_REQUEST && html.contains("déjà un calendrier"));

    assert_eq!(c.post(&uri, &c.admin, "team_nope=").await.0, StatusCode::BAD_REQUEST);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn roles_perimes_sur_post_reviennent_a_la_page_parente(db: PgPool) {
    let c = setup(db).await;
    let (season, divs) = c.season(&["D1"]).await;
    let user: Uuid = sqlx::query_scalar("select id from users").fetch_one(&c.db).await.unwrap();
    let old = jiff::Timestamp::now().as_millisecond() - 13 * 3_600_000;
    let s = SessionData { user_id: user, roles: Roles { admin: true, staff: true }, roles_checked_at: old };
    let cookie = format!("__session={}", sign(&["test-secret".to_string()], &s));
    let base = format!("/admin/saisons/{season}");
    for (uri, back) in [
        ("/admin/saisons/ligues".to_string(), "/admin/saisons".to_string()),
        (format!("{base}/statut"), base.clone()),
        (format!("{base}/divisions"), base.clone()),
        (format!("{base}/divisions/{}/generer", divs[0]), base.clone()),
    ] {
        let (st, loc) = c.post(&uri, &cookie, "").await;
        assert_eq!(st, StatusCode::SEE_OTHER);
        let enc = back.replace('/', "%2F");
        assert_eq!(loc, format!("/auth/discord?prompt=none&returnTo={enc}"), "POST {uri}");
    }
}
