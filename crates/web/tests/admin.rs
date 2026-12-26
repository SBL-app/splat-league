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
    assert!(!html.contains("Fermeture automatique"), "case décochée : pas de pré-saison");

    // Pré-saison cochée par défaut, encore après une erreur seulement si elle l'était.
    let checked = r#"name="preseason" value="1" checked"#;
    assert!(c.get("/admin/saisons", &c.admin).await.1.contains(checked));
    assert!(!c.post("/admin/saisons", &c.admin, &form("2099-01-06")).await.1.contains(checked));
    let (st, loc) = c.post("/admin/saisons", &c.admin, &format!("{}&preseason=1", form("2099-01-05"))).await;
    assert_eq!(st, StatusCode::SEE_OTHER);
    let html = c.get(&loc, &c.admin).await.1;
    assert!(html.contains(r#"value="2098-12-08""#) && html.contains("Vide : 2"), "{html}");
    assert!(html.contains("Fermeture automatique le lun. 22/12 à 00:00"), "{html}");
    assert!(!html.contains(r#"name="required""#) && !html.contains("/liens"));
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

    // Effacement, sans confirmation : le calendrier se régénère.
    let clear = format!("{base}/{}/effacer", divs[0]);
    assert_eq!(c.post(&clear, &c.admin, "").await.0, StatusCode::SEE_OTHER);
    assert_eq!((c.count("matches").await, c.count("weeks").await), (0, 0));

    // Démarrage : grisé tant qu'une division n'a pas de calendrier, puis confirmé dans une fenêtre.
    let page = format!("/admin/saisons/{season}");
    assert_eq!(c.post(&generate, &c.admin, "").await.0, StatusCode::SEE_OTHER);
    sqlx::query("update seasons set status = 'registration' where id = $1").bind(season).execute(&c.db).await.unwrap();
    let html = c.get(&page, &c.admin).await.1;
    assert!(html.contains("Créez d'abord les divisions") && !html.contains("popovertarget=\"demarrer\""), "{html}");
    sqlx::query("update season_teams set division_id = null where division_id = $1").bind(divs[1]).execute(&c.db).await.unwrap();
    assert_eq!(c.post(&format!("{base}/{}/supprimer", divs[1]), &c.admin, "").await.0, StatusCode::SEE_OTHER);
    let html = c.get(&page, &c.admin).await.1;
    for e in ["popovertarget=\"demarrer\"", "name=\"to\" value=\"running\"", "1 équipe(s) sans division ne joueront pas"] {
        assert!(html.contains(e), "{e} absent de {html}");
    }
    assert_eq!(c.post(&format!("{page}/statut"), &c.admin, "to=running").await.0, StatusCode::SEE_OTHER);
    assert!(!c.get(&page, &c.admin).await.1.contains("Démarrer la saison"));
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

/// Champs `l` d'une liste : divisions, puis équipes à placer.
fn lines(divisions: &[&[Uuid]], rest: &[Uuid]) -> String {
    let mut out = "vue=simple".to_string();
    for d in divisions {
        out += "&l=division";
        d.iter().for_each(|t| out += &format!("&l={t}"));
    }
    out += "&l=reste";
    rest.iter().for_each(|t| out += &format!("&l={t}"));
    out
}

fn version(html: &str) -> String {
    html.split(r#"name="version" value=""#).nth(1).unwrap().split('"').next().unwrap().to_string()
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn placement_acces_et_rendu(db: PgPool) {
    let c = setup(db).await;
    let (season, divs) = c.season(&["Alpha", "Beta"]).await;
    c.registered(season, "Placée", Some(divs[0]), 4).await;
    c.registered(season, "<b>Attend</b>", None, 5).await;
    c.registered(season, "Petite", None, 3).await;
    let uri = format!("/admin/saisons/{season}/placement");

    assert_eq!(c.get(&uri, &c.staff).await.0, StatusCode::FORBIDDEN);
    assert_eq!(c.get(&uri, "").await.0, StatusCode::SEE_OTHER);
    assert_eq!(c.post(&uri, &c.staff, "op=confirmer").await.0, StatusCode::FORBIDDEN);
    assert_eq!(c.post(&uri, "", "").await.0, StatusCode::SEE_OTHER);
    assert_eq!(c.get(&format!("/admin/saisons/{}/placement", Uuid::new_v4()), &c.admin).await.0, StatusCode::NOT_FOUND);

    let (st, html) = c.get(&uri, &c.admin).await;
    assert_eq!(st, StatusCode::OK);
    assert!(html.contains("Placement des équipes") && html.contains("1. Alpha") && html.contains("À placer"));
    assert!(html.contains("Placée") && !html.contains("<b>Attend") && html.contains("3 joueurs sur 4 : pas plaçable"));
    assert!(!html.contains("Seeding de départ"), "un seul seeding sans pré-saison");
    // Division vide signalée, avec sa suppression.
    assert!(html.contains("Supprimer Beta") && html.contains(&format!("/divisions/{}/supprimer", divs[1])));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn placement_action(db: PgPool) {
    let c = setup(db).await;
    let (season, divs) = c.season(&["Alpha", "Beta"]).await;
    let a = c.registered(season, "A", None, 4).await;
    let b = c.registered(season, "B", None, 4).await;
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
    let v = version(&c.get(&uri, &c.admin).await.1);
    let send = async |op: &str, list: String| c.post(&uri, &c.admin, &format!("{list}&version={v}&op={op}")).await;

    // Saison en brouillon, puis roster trop petit, puis division vide : refus expliqués avant la confirmation.
    let (st, html) = send("valider", lines(&[&[a], &[b]], &[small])).await;
    assert!(st == StatusCode::BAD_REQUEST && html.contains("ouvrez les inscriptions"));
    c.set_status(season, "registration").await;
    for op in ["valider", "confirmer"] {
        let (st, html) = send(op, lines(&[&[a, small], &[b]], &[])).await;
        assert!(st == StatusCode::BAD_REQUEST && html.contains("moins de 4 joueurs") && html.contains("Petite."), "{op}");
        let (st, html) = send(op, lines(&[&[a, b], &[]], &[small])).await;
        assert!(st == StatusCode::BAD_REQUEST && html.contains("au moins une équipe"), "{op}");
    }

    // Une opération ne fait que réafficher la liste.
    let (st, html) = send(&format!("bas:{a}"), lines(&[&[a], &[b]], &[small])).await;
    assert!(st == StatusCode::OK && html.contains("data-modified"));
    let used = html.split(&format!(r#"value="bas:{a}""#)).nth(1).unwrap().split('>').next().unwrap();
    assert!(used.contains("autofocus") && html.matches(" autofocus").count() == 1, "retour à la flèche utilisée");
    assert!(html.find(&format!("id=\"e-{b}")).unwrap() < html.find(&format!("id=\"e-{a}")).unwrap());
    // Confirmation : divisions créées, laissées vides, équipes sans division.
    let (st, html) = send("valider", lines(&[&[a], &[b]], &[small])).await;
    assert!(
        st == StatusCode::OK
            && html.contains("Enregistrer cette répartition ?")
            && html.contains("Sans division :</strong> Petite")
    );
    assert!(!html.contains("Laissées vides") && !html.contains("sera créée"));
    let html = send("valider", lines(&[&[a, b]], &[small])).await.1;
    assert!(html.contains("Laissées vides :</strong> Beta"));
    assert_eq!((division_of(a).await, division_of(b).await), (None, None), "rien n'est écrit avant la confirmation");

    let saved = format!("{uri}?vue=apres&base=enregistre&saved=1");
    assert_eq!(send("confirmer", lines(&[&[b], &[a]], &[small])).await, (StatusCode::SEE_OTHER, saved.clone()));
    assert_eq!((division_of(b).await, division_of(a).await), (Some(divs[0]), Some(divs[1])));
    assert!(c.get(&saved, &c.admin).await.1.contains("Répartition enregistrée. Vous pouvez encore la modifier."));

    // Un autre admin parti de l'ancien état : refusé, sa liste est conservée, un second envoi l'emporte.
    let list = lines(&[&[a], &[b]], &[small]);
    let (st, html) = send("confirmer", list.clone()).await;
    assert!(st == StatusCode::CONFLICT && html.contains("modifié entre-temps") && html.contains("Votre liste est conservée"));
    assert_eq!(division_of(b).await, Some(divs[0]));
    let form = format!("{list}&version={}&op=confirmer", version(&html));
    assert_eq!(c.post(&uri, &c.admin, &form).await.0, StatusCode::SEE_OTHER);
    assert_eq!(division_of(b).await, Some(divs[1]));

    // Champs falsifiés.
    let (other, _) = c.season(&[]).await;
    let stranger = c.registered(other, "Ailleurs", None, 4).await;
    for list in [lines(&[&[stranger]], &[]), lines(&[&[a, a]], &[]), "vue=simple&l=nope".into(), "vue=simple".into()] {
        assert_eq!(send("confirmer", list).await.0, StatusCode::BAD_REQUEST);
    }
    for op in ["", "autre", "enregistrer", "supprimer:x"] {
        assert_eq!(send(op, lines(&[&[a], &[b]], &[])).await.0, StatusCode::BAD_REQUEST, "{op}");
    }
    assert_eq!(send(&format!("haut:{stranger}"), lines(&[&[a], &[b]], &[])).await.0, StatusCode::NOT_FOUND);

    // Une équipe placée absente de la liste envoyée : refus, jamais de retrait en silence.
    let v = version(&c.get(&uri, &c.admin).await.1);
    for op in ["valider", "confirmer", "ajouter"] {
        let (st, html) = c.post(&uri, &c.admin, &format!("{}&version={v}&op={op}", lines(&[&[a]], &[small]))).await;
        assert!(st == StatusCode::CONFLICT && html.contains("était incomplète") && html.contains("« À placer » : B."), "{op}");
    }
    assert_eq!(division_of(b).await, Some(divs[1]));
    // Double clic sur la validation : le second envoi réussit aussi.
    let form = format!("{}&version={v}&op=confirmer", lines(&[&[b], &[a]], &[small]));
    for _ in 0..2 {
        assert_eq!(c.post(&uri, &c.admin, &form).await, (StatusCode::SEE_OTHER, saved.clone()));
    }

    // Division avec calendrier : ses équipes et ses limites sont fixes, refus avant la confirmation.
    let e = c.registered(season, "E", Some(divs[1]), 4).await;
    let d = c.registered(season, "D", Some(divs[0]), 4).await;
    let generate = async |d: Uuid| c.post(&format!("/admin/saisons/{season}/divisions/{d}/generer"), &c.admin, "").await.0;
    assert_eq!(generate(divs[1]).await, StatusCode::SEE_OTHER);
    let html = c.get(&uri, &c.admin).await.1;
    assert!(html.contains("calendrier généré") && html.contains("seeding-form"));
    for (op, movable) in [(b, true), (d, true), (small, true), (a, false), (e, false)] {
        assert_eq!(html.contains(&format!(r#"value="haut:{op}""#)), movable);
        assert_eq!(html.contains(&format!(r#"value="retirer:{op}""#)), movable);
    }
    assert!(!html.contains("haut:limite-1"));
    let v = version(&html);
    let send = async |op: &str, list: String| c.post(&uri, &c.admin, &format!("{list}&version={v}&op={op}")).await;
    let ok = || lines(&[&[b, d], &[a, e]], &[small]);
    for list in [lines(&[&[b, d, a], &[e]], &[small]), lines(&[&[b, d, a, e]], &[small]), lines(&[&[b], &[d, a, e]], &[small])] {
        let (st, html) = send("valider", list).await;
        assert!(st == StatusCode::BAD_REQUEST && html.contains("Beta a déjà un calendrier") && !html.contains("Valider ces"));
    }
    for op in [format!("bas:{d}"), format!("retirer:{a}"), "haut:limite-1".into(), "supprimer:1".into(), format!("haut:{small}")]
    {
        let (st, html) = send(&op, ok()).await;
        assert!(st == StatusCode::BAD_REQUEST && html.contains("Beta a déjà un calendrier"), "{op}");
        assert!(!html.contains("data-modified"), "{op} : la liste reste celle d'avant");
    }
    let (st, html) = send("valider", ok()).await;
    assert!(st == StatusCode::OK && html.contains("Enregistrer cette répartition ?"));
    let (st, html) = send("ajouter", ok()).await;
    assert!(st == StatusCode::OK && html.contains("Division 3"));

    // Saison commencée : plus de nouvelle division, ni bouton, ni opération, ni confirmation.
    c.set_status(season, "running").await;
    assert!(!c.get(&uri, &c.admin).await.1.contains(r#"value="ajouter""#));
    for (op, list) in [("ajouter", ok()), ("valider", lines(&[&[b], &[a, e], &[d]], &[small]))] {
        let (st, html) = send(op, list).await;
        assert!(st == StatusCode::BAD_REQUEST && html.contains("La saison a commencé") && !html.contains("Valider ces"), "{op}");
    }
    c.set_status(season, "registration").await;
    let form = format!("{}&version={v}&op=confirmer", ok());
    assert_eq!(generate(divs[0]).await, StatusCode::SEE_OTHER);
    let html = c.get(&uri, &c.admin).await.1;
    assert!(html.contains("Lecture seule") && !html.contains("seeding-form"));
    assert_eq!(c.post(&uri, &c.admin, &form).await.0, StatusCode::CONFLICT);
}

fn imposed_form(stage: &str) -> String {
    let games: Vec<String> =
        (1..=7).map(|n| format!("mode_{n}={}&stage_{n}={stage}", if n % 2 == 0 { "RM" } else { "SZ" })).collect();
    format!("map_mode=imposed&{}", games.join("&"))
}

fn pickban_form(extra: &str) -> String {
    let modes: Vec<String> = (1..=7).map(|n| format!("mode_{n}={}", if n % 2 == 0 { "RM" } else { "SZ" })).collect();
    format!("map_mode=pickban&{}&game0_stage=makomart&{extra}", modes.join("&"))
}

/// Saison avec deux divisions de deux équipes, calendriers générés (semaines en 2027, donc à venir).
async fn season_with_calendars(c: &Ctx) -> Uuid {
    let (season, divs) = c.season(&["Alpha", "Beta"]).await;
    for (i, d) in divs.iter().enumerate() {
        c.team(*d, &format!("A{i}")).await;
        c.team(*d, &format!("B{i}")).await;
        let uri = format!("/admin/saisons/{season}/divisions/{d}/generer");
        assert_eq!(c.post(&uri, &c.admin, "").await.0, StatusCode::SEE_OTHER);
    }
    season
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn semaines_acces_et_tableau_partiel(db: PgPool) {
    let c = setup(db).await;
    let season = season_with_calendars(&c).await;
    let list = format!("/admin/saisons/{season}/semaines");
    let one = format!("{list}/1");
    for uri in [&list, &one] {
        assert_eq!(c.get(uri, &c.staff).await.0, StatusCode::FORBIDDEN, "GET {uri}");
        assert_eq!(c.get(uri, "").await.0, StatusCode::SEE_OTHER, "GET {uri}");
        assert_eq!(c.get(uri, &c.admin).await.0, StatusCode::OK, "GET {uri}");
    }
    assert_eq!(c.post(&one, &c.staff, "").await.0, StatusCode::FORBIDDEN);
    assert_eq!(c.post(&one, "", "").await.0, StatusCode::SEE_OTHER);
    assert_eq!(c.get(&format!("{list}/99"), &c.admin).await.0, StatusCode::NOT_FOUND);
    assert_eq!(c.get(&format!("{list}/x"), &c.admin).await.0, StatusCode::NOT_FOUND);
    assert_eq!(c.get(&format!("/admin/saisons/{}/semaines", Uuid::new_v4()), &c.admin).await.0, StatusCode::NOT_FOUND);

    // Toutes « à faire », avec avertissement (semaines régulières à venir).
    let (_, html) = c.get(&list, &c.admin).await;
    assert!(html.contains("à faire") && !html.contains("partielle") && html.contains("n'est pas entièrement configurée"));
    assert!(html.contains("lun. 04/01 à 00:00"));

    // Semaine 1 configurée pour une seule division : « partielle ».
    let week: Uuid =
        sqlx::query_scalar("select w.id from weeks w join divisions d on d.id = w.division_id where w.index = 1 and d.rank = 1")
            .fetch_one(&c.db)
            .await
            .unwrap();
    let games = (1..=7).map(|n| (n, splat_core::Mode::SZ, "makomart".to_string())).collect();
    splat_db::week_config::set_week_config(&c.db, week, &splat_db::week_config::WeekConfig::Imposed { games }).await.unwrap();
    let (_, html) = c.get(&list, &c.admin).await;
    assert_eq!(html.matches("partielle").count(), 1);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn semaine_imposee_sur_deux_divisions_et_copie(db: PgPool) {
    let c = setup(db).await;
    let season = season_with_calendars(&c).await;
    let one = format!("/admin/saisons/{season}/semaines/1");
    let (st, loc) = c.post(&one, &c.admin, &imposed_form("makomart")).await;
    assert_eq!((st, loc.as_str()), (StatusCode::SEE_OTHER, format!("/admin/saisons/{season}/semaines?saved=1").as_str()));
    assert_eq!(c.count("week_games").await, 14);
    let imposed: i64 =
        sqlx::query_scalar("select count(*) from weeks where index = 1 and map_mode = 'imposed' and bans_per_turn = 1")
            .fetch_one(&c.db)
            .await
            .unwrap();
    assert_eq!(imposed, 2);
    let (_, html) = c.get(&format!("/admin/saisons/{season}/semaines"), &c.admin).await;
    assert!(html.contains("configurée") && !html.contains("enregistrée"));

    // Le formulaire de la semaine 1 reflète la configuration ; la semaine 2 se préremplit par copie, sans rien écrire.
    let (_, html) = c.get(&one, &c.admin).await;
    assert_eq!(html.matches(r#"value="makomart" selected"#).count(), 7);
    let two = format!("/admin/saisons/{season}/semaines/2");
    let (_, html) = c.get(&two, &c.admin).await;
    assert!(html.contains("Copier la semaine précédente") && !html.contains(r#"value="makomart" selected"#));
    let (st, html) = c.get(&format!("{two}?copier=1"), &c.admin).await;
    assert!(st.is_success() && html.contains("prérempli") && html.matches(r#"value="makomart" selected"#).count() == 7);
    assert_eq!(c.count("week_games").await, 14);
    assert!(!c.get(&one, &c.admin).await.1.contains("Copier la semaine précédente"));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn semaine_cartes_generees(db: PgPool) {
    let c = setup(db).await;
    let season = season_with_calendars(&c).await;
    let one = format!("/admin/saisons/{season}/semaines/1");
    assert!(c.get(&one, &c.admin).await.1.contains("Générer les cartes"));
    assert_eq!(c.post(&one, &c.admin, &imposed_form("makomart")).await.0, StatusCode::SEE_OTHER);

    // Modes changés mais pas enregistrés : conservés ; cartes toutes différentes ; base intacte.
    let form = (1..=7).map(|n| format!("mode_{n}=CB&stage_{n}=")).collect::<Vec<_>>().join("&") + "&map_mode=imposed&op=generer";
    assert_eq!(c.post(&one, &c.staff, &form).await.0, StatusCode::FORBIDDEN);
    let (st, html) = c.post(&one, &c.admin, &form).await;
    assert!(
        st == StatusCode::OK && html.contains("Cartes tirées au hasard") && html.contains("rien n&#39;est enregistré"),
        "{html}"
    );
    assert_eq!(html.matches(r#"<option value="CB" selected>"#).count(), 7);
    let games = html.split("Pick/ban</legend>").next().unwrap();
    let drawn: Vec<_> = splat_core::splatoon::STAGES
        .iter()
        .map(|s| games.matches(&format!(r#"<option value="{}" selected>"#, s.id)).count())
        .filter(|n| *n > 0)
        .collect();
    assert_eq!(drawn, [1; 7]);
    let kept: i64 =
        sqlx::query_scalar("select count(*) from week_games where stage = 'makomart'").fetch_one(&c.db).await.unwrap();
    assert_eq!((kept, c.count("week_games").await), (14, 14));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn semaine_pickban_liste_explicite(db: PgPool) {
    let c = setup(db).await;
    let season = season_with_calendars(&c).await;
    let one = format!("/admin/saisons/{season}/semaines/1");
    let extra = "bans_per_turn=2&pool_all_SZ=1&pool_stage_RM=makomart&pool_stage_RM=wahoo-world";
    assert_eq!(c.post(&one, &c.admin, &pickban_form(extra)).await.0, StatusCode::SEE_OTHER);
    let (bans, g0): (i32, String) =
        sqlx::query_as("select bans_per_turn, game0_stage from weeks where index = 1 limit 1").fetch_one(&c.db).await.unwrap();
    assert_eq!((bans, g0.as_str()), (2, "makomart"));
    assert_eq!(c.count("week_pools").await, 4); // SZ et RM, pour chacune des 2 divisions
    let rm: (bool, Vec<String>) =
        sqlx::query_as("select all_stages, stages from week_pools where mode = 'RM' limit 1").fetch_one(&c.db).await.unwrap();
    assert_eq!(rm, (false, vec!["makomart".to_string(), "wahoo-world".to_string()]));
    let (_, html) = c.get(&one, &c.admin).await;
    assert!(html.contains(r#"value="pickban" checked"#) && html.contains(r#"value="wahoo-world" checked"#));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn semaine_erreurs_de_validation(db: PgPool) {
    let c = setup(db).await;
    let season = season_with_calendars(&c).await;
    let one = format!("/admin/saisons/{season}/semaines/1");

    let (st, html) = c.post(&one, &c.admin, &pickban_form("bans_per_turn=4&pool_all_SZ=1&pool_all_RM=1")).await;
    assert!(st == StatusCode::BAD_REQUEST && html.contains("bans par tour entre 0 et 3"));
    // Liste vide pour un mode utilisé : motif du service.
    let (st, html) = c.post(&one, &c.admin, &pickban_form("bans_per_turn=1&pool_all_SZ=1")).await;
    assert!(st == StatusCode::BAD_REQUEST && html.contains("liste vide pour le mode RM"));
    // Carte en double (formulaire forgé) : refusée par le service, motif affiché.
    let (st, html) = c
        .post(&one, &c.admin, &pickban_form("bans_per_turn=1&pool_all_SZ=1&pool_stage_RM=makomart&pool_stage_RM=makomart"))
        .await;
    assert!(st == StatusCode::BAD_REQUEST && html.contains("carte en double pour le mode RM : makomart"), "{html}");
    // Génération en pick/ban : saisie intacte, et un message.
    let (st, html) = c.post(&one, &c.admin, &(pickban_form("bans_per_turn=2&pool_all_SZ=1") + "&op=generer")).await;
    assert!(st == StatusCode::OK && html.contains("Rien à générer en pick/ban") && html.contains(r#"value="pickban" checked"#));
    assert!(html.contains(r#"<option value="2" selected>"#));
    // Carte manquante en cartes imposées : refus avant le service, saisie conservée.
    let (st, html) = c.post(&one, &c.admin, &imposed_form("")).await;
    assert!(st == StatusCode::BAD_REQUEST && html.contains("Choisissez une carte pour la manche 1"));
    assert!(html.contains(r#"<option value="RM" selected>"#));
    assert_eq!(c.count("week_games").await, 0);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn semaine_verrouillee_en_lecture_seule(db: PgPool) {
    let c = setup(db).await;
    let season = season_with_calendars(&c).await;
    sqlx::query("update matches set status = 'in_progress' where id = (select id from matches limit 1)")
        .execute(&c.db)
        .await
        .unwrap();
    let index: i32 =
        sqlx::query_scalar("select w.index from matches m join weeks w on w.id = m.week_id where m.status = 'in_progress'")
            .fetch_one(&c.db)
            .await
            .unwrap();
    let uri = format!("/admin/saisons/{season}/semaines/{index}");
    let (st, html) = c.get(&uri, &c.admin).await;
    assert!(st.is_success() && html.contains("Semaine verrouillée") && html.contains("<fieldset disabled>"));
    assert!(!html.contains("Enregistrer la configuration") && !html.contains("Générer les cartes"));
    for op in ["", "&op=generer"] {
        let (st, html) = c.post(&uri, &c.admin, &(imposed_form("makomart") + op)).await;
        assert!(st == StatusCode::BAD_REQUEST && html.contains("règles figées"));
    }
    assert_eq!(c.count("week_games").await, 0);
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

/// Playoffs (#264) : réglés à la création, modifiés, puis démarrés une fois la phase régulière terminée.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn playoffs_reglage_et_demarrage(db: PgPool) {
    let c = setup(db).await;
    let (season, _) = c.season(&[]).await;
    let page = format!("/admin/saisons/{season}");
    let (_, html) = c.get(&page, &c.admin).await;
    assert!(html.contains(r#"<option value="double" selected>"#) && html.contains(r#"name="third_place" value="1" checked"#));

    let create = format!("{page}/divisions");
    let fields = "playoff_teams=6&playoff_format=double&third_place=1&low_seeds=losers";
    assert_eq!(c.post(&create, &c.admin, &format!("name=D1&rank=1&{fields}")).await.0, StatusCode::SEE_OTHER);
    let config = || async {
        sqlx::query_as::<_, (Option<i32>, String)>("select playoff_teams, playoff_format from divisions")
            .fetch_one(&c.db)
            .await
            .unwrap()
    };
    assert_eq!(config().await, (Some(6), "double_low_seeds".into()));
    let (st, html) = c.post(&create, &c.admin, "name=D2&rank=2&playoff_teams=5&playoff_format=double").await;
    assert!(st == StatusCode::BAD_REQUEST && html.contains("4, 6 ou 8 équipes") && c.count("divisions").await == 1, "{html}");

    let div: Uuid = sqlx::query_scalar("select id from divisions").fetch_one(&c.db).await.unwrap();
    let playoffs = format!("{page}/divisions/{div}/playoffs");
    assert_eq!(c.post(&playoffs, &c.staff, "playoff_teams=4&playoff_format=single").await.0, StatusCode::FORBIDDEN);
    for (form, expected) in [
        ("playoff_teams=4&playoff_format=single", (Some(4), "single")),
        ("playoff_teams=&playoff_format=double", (None, "single")),
        ("playoff_teams=4&playoff_format=double&low_seeds=losers", (Some(4), "double")),
        ("playoff_teams=4&playoff_format=single&third_place=1", (Some(4), "single_third_place")),
    ] {
        assert_eq!(c.post(&playoffs, &c.admin, form).await.0, StatusCode::SEE_OTHER);
        assert_eq!(config().await, (expected.0, expected.1.into()), "{form}");
    }

    for name in ["Alpha", "Bravo", "Charlie", "Delta"] {
        c.team(div, name).await;
    }
    c.post(&format!("{page}/divisions/{div}/generer"), &c.admin, "").await;
    sqlx::query("update seasons set status = 'running'").execute(&c.db).await.unwrap();
    let start = format!("{page}/divisions/{div}/demarrer-playoffs");
    let (_, html) = c.get(&page, &c.admin).await;
    assert!(html.contains("il reste 6 match(s) de phase régulière à terminer") && !html.contains(&start), "{html}");
    let (st, html) = c.post(&start, &c.admin, "").await;
    assert!(st == StatusCode::BAD_REQUEST && html.contains("il reste 6 match(s)"));

    // Alpha > Bravo > Charlie > Delta.
    sqlx::query(
        "update matches m set status = 'forfeit', forfeit_loser = case when
             (select name from teams t join season_teams s on s.team_id = t.id where s.id = m.team_a_id)
           < (select name from teams t join season_teams s on s.team_id = t.id where s.id = m.team_b_id) then 'B' else 'A' end",
    )
    .execute(&c.db)
    .await
    .unwrap();
    let (_, html) = c.get(&page, &c.admin).await;
    assert!(html.contains(&start) && html.contains("Alpha, Bravo, Charlie, Delta"), "{html}");
    let (_, public) = c.get(&format!("/divisions/{div}"), "").await;
    assert!(
        public.contains("À déterminer") && public.contains("4e au classement") && !public.contains("Classement de la division")
    );
    assert_eq!(c.post(&start, &c.staff, "").await.0, StatusCode::FORBIDDEN);
    assert_eq!(c.post(&start, &c.admin, "").await.0, StatusCode::SEE_OTHER);
    let (_, html) = c.get(&page, &c.admin).await;
    assert!(html.contains("démarrés") && !html.contains(&start));

    let (_, public) = c.get(&format!("/divisions/{div}"), "").await;
    let at = |s: &str| public.find(s).unwrap_or_else(|| panic!("« {s} » absent : {public}"));
    assert!(
        at("<h2>Playoffs</h2>") < at("Classement de la division")
            && at("Classement de la division") < at("Classement de la phase régulière")
    );
    assert!(at("Vainqueur match 1") > 0 && at("3e place, à venir") > 0 && at("En course") > 0);
    assert!(!public.contains("(playoffs)"), "les semaines de playoffs ne sont que dans l'arbre");
    assert!(!public.contains("Arbre gagnant") && !public.contains("Arbre perdant"), "noms réservés à l'élimination double");
    let team: Uuid = sqlx::query_scalar(
        "select t.team_id from matches m join season_teams t on t.id = m.team_a_id where m.kind = 'playoff' limit 1",
    )
    .fetch_one(&c.db)
    .await
    .unwrap();
    assert!(public.contains(&format!(r#"<tr data-team="{team}">"#)) && public.contains("/team-hover.js"));
    assert!(public.contains(&format!(r#"class="bracket-team" data-team="{team}""#)), "survol d'une équipe de l'arbre");
    let semi: Uuid = sqlx::query_scalar("select id from matches where kind = 'playoff' and playoff_position = 0")
        .fetch_one(&c.db)
        .await
        .unwrap();
    assert!(public.contains(&format!(r#"<a href="/matchs/{semi}">Match 1</a>"#)));
}

/// Tournoi (#266) : créé depuis le formulaire des saisons, têtes de série réglées, démarré à 5 équipes, page publique.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn tournoi_de_la_creation_a_l_arbre(db: PgPool) {
    let c = setup(db).await;
    c.post("/admin/saisons/ligues", &c.admin, "name=Ligue").await;
    let league: Uuid = sqlx::query_scalar("select id from leagues").fetch_one(&c.db).await.unwrap();
    let form = format!(
        "kind=tournament&league_id={league}&name=Coupe&first_monday=&starts_at=2099-01-10T14:00&catchup_weeks=1&preseason=1"
    );
    let (st, html) = c.post("/admin/saisons", &c.admin, &form.replace("2099-01-10T14:00", "")).await;
    assert!(st == StatusCode::BAD_REQUEST && html.contains("Indiquez le jour et"), "{html}");
    let (st, page) = c.post("/admin/saisons", &c.admin, &form).await;
    assert_eq!(st, StatusCode::SEE_OTHER);
    let id: Uuid = page.rsplit('/').next().unwrap().parse().unwrap();
    let public = format!("/saisons/{id}");
    assert_eq!(c.get(&public, "").await.0, StatusCode::NOT_FOUND, "brouillon");
    let (_, html) = c.get(&page, &c.admin).await;
    assert!(html.contains("Aucune équipe inscrite") && html.contains("Ouvrir les inscriptions"), "{html}");
    assert!(!html.contains("/pre-saison") && !html.contains("/placement") && !html.contains("Démarrer le tournoi"));
    assert!(c.get(&format!("{page}/semaines"), &c.admin).await.1.contains("Les tours sont créés au démarrage"));

    c.post(&format!("{page}/statut"), &c.admin, "to=registration").await;
    let mut teams = vec![];
    for name in ["Alpha", "Bravo", "Charlie", "Delta", "Echo", "Foxtrot"] {
        teams.push(c.registered(id, name, None, if name == "Foxtrot" { 3 } else { 4 }).await);
    }
    let (_, html) = c.get(&page, &c.admin).await;
    assert!(html.contains("5 équipes participent, dans l'ordre : Alpha, Bravo, Charlie, Delta, Echo."), "{html}");
    assert!(html.contains("Exemptées du premier tour : Alpha, Bravo, Charlie.") && html.contains("moins de 4 joueurs"));
    assert!(html.contains("Début : sam. 10/01 à 14:00.") && html.contains("6 tours, joués à la suite"), "{html}");
    let (st, html) = c.get(&public, "").await;
    assert!(
        st.is_success() && html.contains("Équipes inscrites") && html.contains("sam. 10/01 à 14:00") && !html.contains("Tableau"),
        "{html}"
    );

    // Echo passe en tête ; simple, sans match pour la 3e place.
    let seeds = |last: &str| {
        let places = ["1", "2", "3", "4", last, "6"];
        let fields: Vec<String> = teams.iter().zip(places).map(|(t, p)| format!("{t}={p}")).collect();
        format!("starts_at=2099-01-11T10:30&playoff_format=single&pickban_from=final&{}", fields.join("&"))
    };
    let save = format!("{page}/tournoi");
    assert_eq!(c.post(&save, &c.staff, &seeds("1")).await.0, StatusCode::FORBIDDEN);
    let (st, html) = c.post(&save, &c.admin, &seeds("x")).await;
    assert!(st == StatusCode::BAD_REQUEST && html.contains("nombres entiers"));
    assert_eq!(c.post(&save, &c.admin, &seeds("1")).await.0, StatusCode::SEE_OTHER);
    let (_, html) = c.get(&page, &c.admin).await;
    assert!(html.contains("dans l'ordre : Echo, Alpha, Bravo, Charlie, Delta."), "{html}");
    assert!(
        html.contains("3 tours, joués à la suite. Début : dim. 11/01 à 10:30.")
            && html.contains(r#"<option value="single" selected>"#)
    );

    assert_eq!(c.post(&format!("{page}/statut"), &c.staff, "to=running").await.0, StatusCode::FORBIDDEN);
    assert_eq!(c.post(&format!("{page}/statut"), &c.admin, "to=running").await.0, StatusCode::SEE_OTHER);
    assert_eq!((c.count("weeks").await, c.count("matches").await), (3, 1), "Charlie-Delta ; Alpha-Bravo attend la fin du tour");
    let (_, html) = c.get(&page, &c.admin).await;
    assert!(html.contains("5 équipes, élimination simple") && !html.contains(&save), "{html}");
    let (_, html) = c.get(&format!("{page}/semaines"), &c.admin).await;
    assert!(
        html.contains("Configuration des matchs")
            && html.contains("Demi-finales")
            && html.contains("configurée")
            && html.matches("<td>Pick/ban</td>").count() == 1,
        "{html}"
    );
    let (_, html) = c.get(&format!("{page}/cloture"), &c.admin).await;
    assert!(html.contains("Clore le tournoi") && !html.contains("Clore la saison"), "{html}");

    let (st, bracket) = c.get(&public, "").await;
    assert_eq!(st, StatusCode::SEE_OTHER);
    let (_, html) = c.get(&bracket, "").await;
    assert!(html.contains("Début : dim. 11/01 à 10:30.") && !html.contains("du dim."), "{html}");
    assert!(html.contains("attend le tour 1") && !html.contains("Tour 1 en cours"), "pas commencé : {html}");
    sqlx::query("update weeks set starts_at = now()").execute(&c.db).await.unwrap();
    let (_, html) = c.get(&bracket, "").await;
    assert!(html.contains("Tour 1 en cours (Premier tour). Matchs joués : 0 sur 1."), "{html}");
    assert!(html.contains("Arbre du tournoi") && html.contains("Coupe</h1>") && html.contains("Vainqueur match 1"), "{html}");
    assert!(!html.contains("Playoffs") && !html.contains("phase régulière") && !html.contains("Foxtrot"), "{html}");
    let m: Uuid = sqlx::query_scalar("select id from matches where playoff_round = 1").fetch_one(&c.db).await.unwrap();
    let (_, html) = c.get(&format!("/matchs/{m}"), "").await;
    assert!(
        html.contains("Tour 1") && html.contains("dim. 11/01 à 10:30") && !html.contains("Semaine") && !html.contains("Tableau,"),
        "{html}"
    );
    // Consigne aux équipes et au staff : avant l'heure, pendant, puis plus rien une fois le match joué.
    let shown = |sql: &'static str| {
        let (c, url) = (&c, format!("/matchs/{m}"));
        async move {
            sqlx::query(sql).execute(&c.db).await.unwrap();
            let (_, html) = c.get(&url, &c.staff).await;
            (html.contains("Ne le jouez pas avant"), html.contains("vous pouvez jouer"))
        }
    };
    assert_eq!(shown("select 1").await, (true, false));
    assert_eq!(shown("update matches set scheduled_at = now()").await, (false, true));
    assert_eq!(shown("update matches set status = 'validated'").await, (false, false));
    let (_, html) = c.get("/", "").await;
    assert!(html.contains("<h2>Tournois</h2>") && html.contains("5 équipes") && !html.contains("Voir la saison"), "{html}");
    assert!(c.get("/saisons", "").await.1.contains("Tournoi</span>"));
}
