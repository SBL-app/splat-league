//! Back-office de la pré-saison (#25) : configuration et rondes sur la page de la saison, proposition, éligibilité
//! et panneau de détail sur l'écran de placement. Base jetable, pas d'appel Discord.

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

    async fn scalar<T: for<'r> sqlx::Decode<'r, sqlx::Postgres> + sqlx::Type<sqlx::Postgres> + Send + Unpin>(
        &self,
        sql: &'static str,
        bind: Uuid,
    ) -> T {
        sqlx::query_scalar(sql).bind(bind).fetch_one(&self.db).await.unwrap()
    }

    /// Saison (inscriptions ouvertes, premier lundi 2027-01-04) et ses divisions.
    async fn season(&self, divisions: &[&str]) -> (Uuid, Vec<Uuid>) {
        let league: Uuid =
            self.scalar("insert into leagues (organization_id, name) values ($1, 'L') returning id", self.org).await;
        let season: Uuid = sqlx::query_scalar(
            "insert into seasons (organization_id, league_id, name, first_monday, status)
             values ($1, $2, 'Saison 1', '2027-01-04', 'registration') returning id",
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

    /// Équipe inscrite sans division, avec `players` joueurs actifs ; renvoie l'id de `season_teams`.
    async fn registered(&self, season: Uuid, name: &str, players: usize) -> Uuid {
        let team: Uuid = sqlx::query_scalar("insert into teams (organization_id, name) values ($1, $2) returning id")
            .bind(self.org)
            .bind(name)
            .fetch_one(&self.db)
            .await
            .unwrap();
        let st: Uuid =
            sqlx::query_scalar("insert into season_teams (organization_id, season_id, team_id) values ($1, $2, $3) returning id")
                .bind(self.org)
                .bind(season)
                .bind(team)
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
}

async fn read(res: Response<Body>) -> (StatusCode, String) {
    let status = res.status();
    if status.is_redirection() {
        return (status, res.headers()["location"].to_str().unwrap().to_string());
    }
    (status, String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap())
}

const CONFIG: &str = "enabled=1&rounds=2&first_monday=2026-11-30&required=1&min_matches=";

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn configuration_et_rondes(db: PgPool) {
    let c = setup(db).await;
    let (season, _) = c.season(&["Alpha"]).await;
    for name in ["A", "B", "C", "D", "E"] {
        c.registered(season, name, 4).await;
    }
    let page = format!("/admin/saisons/{season}");
    let config = format!("{page}/pre-saison");

    assert_eq!(c.post(&config, &c.staff, CONFIG).await.0, StatusCode::FORBIDDEN);
    assert_eq!(c.post(&format!("/admin/saisons/{}/pre-saison", Uuid::new_v4()), &c.admin, CONFIG).await.0, StatusCode::NOT_FOUND);
    let html = c.get(&page, &c.admin).await.1;
    assert!(html.contains("Suggéré : 3 pour 5 équipe(s)"), "⌈log₂ 5⌉ = 3");

    // Validation : un lundi, avant la saison régulière.
    let (st, html) = c.post(&config, &c.admin, "enabled=1&rounds=2&first_monday=2026-12-01").await;
    assert!(st == StatusCode::BAD_REQUEST && html.contains("commence un lundi"));
    let (st, html) = c.post(&config, &c.admin, "enabled=1&rounds=deux&first_monday=2026-11-30").await;
    assert!(st == StatusCode::BAD_REQUEST && html.contains("nombres entiers"));
    for rounds in ["0", "17", "2147483647"] {
        let (st, html) = c.post(&config, &c.admin, &format!("enabled=1&rounds={rounds}&first_monday=2026-11-30")).await;
        assert!(st == StatusCode::BAD_REQUEST && html.contains("entre 1 et 16"), "{rounds} rondes");
    }
    for min in ["3", "-1"] {
        let (st, html) =
            c.post(&config, &c.admin, &format!("enabled=1&rounds=2&first_monday=2026-11-30&min_matches={min}")).await;
        assert!(st == StatusCode::BAD_REQUEST && html.contains("compris entre 0 et le nombre de rondes"), "minimum {min}");
    }
    // 2 rondes à partir du 28/12 : la seconde déborderait sur la saison régulière (04/01).
    let (st, html) = c.post(&config, &c.admin, "enabled=1&rounds=2&first_monday=2026-12-28").await;
    assert!(st == StatusCode::BAD_REQUEST && html.contains("au plus tard au début de la saison régulière"));
    assert!(c.post(&config, &c.admin, "enabled=1&rounds=1&first_monday=2026-12-28").await.0 == StatusCode::SEE_OTHER);

    assert_eq!(c.post(&config, &c.admin, CONFIG).await, (StatusCode::SEE_OTHER, page.clone()));
    let rounds: i32 = c.scalar("select preseason_rounds from seasons where id = $1", season).await;
    assert_eq!(rounds, 2);
    let html = c.get(&page, &c.admin).await.1;
    assert!(html.contains("Vide : 1 (⌈rondes / 2⌉)") && html.contains("Générer la ronde 1"));

    // Ronde 1 : crée le conteneur et les matchs ; la ronde 2 devient la suivante.
    let r1 = format!("{page}/pre-saison/rondes/1");
    assert_eq!(c.post(&r1, &c.admin, "op=generer").await.0, StatusCode::SEE_OTHER);
    let n: i64 =
        c.scalar("select count(*) from matches m join divisions d on d.id = m.division_id where d.season_id = $1", season).await;
    assert_eq!(n, 2);
    let html = c.get(&page, &c.admin).await.1;
    assert!(html.contains("Régénérer") && html.contains(r#"value="generer""#) && !html.contains("déjà planifié"));
    assert_eq!(c.post(&r1, &c.admin, "op=regenerer").await.0, StatusCode::SEE_OTHER);
    assert_eq!(c.post(&r1, &c.staff, "op=regenerer").await.0, StatusCode::FORBIDDEN);
    assert_eq!(c.post(&r1, "", "op=regenerer").await.0, StatusCode::SEE_OTHER);

    // Ronde générée : rondes et premier lundi figés, désactivation refusée.
    let (st, html) = c.post(&config, &c.admin, "enabled=1&rounds=3&first_monday=2026-11-30").await;
    assert!(st == StatusCode::BAD_REQUEST && html.contains("ne changent plus"));
    let (st, html) = c.post(&config, &c.admin, "").await;
    assert!(st == StatusCode::BAD_REQUEST && html.contains("ne peut plus être désactivée"));

    // Ronde 2 générée : la ronde 1 ne se régénère plus (bouton désactivé, raison, refus serveur).
    let r2 = format!("{page}/pre-saison/rondes/2");
    assert_eq!(c.post(&r2, &c.admin, "op=generer").await.0, StatusCode::SEE_OTHER);
    let html = c.get(&page, &c.admin).await.1;
    assert!(html.contains("une ronde suivante est déjà générée") && html.contains(r#"disabled name="op" value="regenerer""#));
    let (st, html) = c.post(&r1, &c.admin, "op=regenerer").await;
    assert!(st == StatusCode::BAD_REQUEST && html.contains("une ronde suivante est déjà générée"));

    // Un match de la ronde 2 planifié : même chose pour elle.
    sqlx::query(
        "update matches set scheduled_at = now() where id = (select m.id from matches m join weeks w on w.id = m.week_id
         join divisions d on d.id = m.division_id where d.season_id = $1 and w.index = 2 limit 1)",
    )
    .bind(season)
    .execute(&c.db)
    .await
    .unwrap();
    assert!(c.get(&page, &c.admin).await.1.contains("un match de la ronde est déjà planifié"));
    let (st, html) = c.post(&r2, &c.admin, "op=regenerer").await;
    assert!(st == StatusCode::BAD_REQUEST && html.contains("déjà planifié"));

    // Saison démarrée : configuration refusée.
    sqlx::query("update seasons set status = 'running' where id = $1").bind(season).execute(&c.db).await.unwrap();
    let (st, html) = c.post(&config, &c.admin, "enabled=1&rounds=2&first_monday=2026-11-30&min_matches=2").await;
    assert!(st == StatusCode::BAD_REQUEST && html.contains("interdit cette modification"));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn saison_d_une_autre_organisation(db: PgPool) {
    let c = setup(db).await;
    let org: Uuid =
        sqlx::query_scalar("insert into organizations (discord_guild_id, name) values ('guild2', 'Autre') returning id")
            .fetch_one(&c.db)
            .await
            .unwrap();
    let league: Uuid = c.scalar("insert into leagues (organization_id, name) values ($1, 'L2') returning id", org).await;
    let season: Uuid = sqlx::query_scalar(
        "insert into seasons (organization_id, league_id, name, first_monday, status)
         values ($1, $2, 'Ailleurs', '2027-01-04', 'registration') returning id",
    )
    .bind(org)
    .bind(league)
    .fetch_one(&c.db)
    .await
    .unwrap();
    let base = format!("/admin/saisons/{season}");
    assert_eq!(c.post(&format!("{base}/pre-saison"), &c.admin, CONFIG).await.0, StatusCode::NOT_FOUND);
    assert_eq!(c.post(&format!("{base}/pre-saison/rondes/1"), &c.admin, "op=generer").await.0, StatusCode::NOT_FOUND);
    let st: Uuid = c
        .scalar(
            "with t as (insert into teams (organization_id, name) values ($1, 'X') returning id)
             insert into season_teams (organization_id, season_id, team_id)
             select $1, s.id, t.id from seasons s, t where s.organization_id = $1 returning id",
            org,
        )
        .await;
    assert_eq!(c.post(&format!("{base}/placement/eligibilite/{st}"), &c.admin, "forcer=1").await.0, StatusCode::NOT_FOUND);
    let rounds: Option<i32> = c.scalar("select preseason_rounds from seasons where id = $1", season).await;
    assert_eq!(rounds, None);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn placement_proposition_eligibilite_et_detail(db: PgPool) {
    let c = setup(db).await;
    let (season, divs) = c.season(&["Alpha", "Beta"]).await;
    let mut teams = vec![];
    for i in 0..4 {
        teams.push(c.registered(season, &format!("T{i}"), 4).await);
    }
    let uri = format!("/admin/saisons/{season}/placement");
    assert_eq!(c.post(&format!("/admin/saisons/{season}/pre-saison"), &c.admin, CONFIG).await.0, StatusCode::SEE_OTHER);

    // Pré-saison obligatoire, aucun match joué : toutes non éligibles, raison de core affichée.
    let html = c.get(&uri, &c.admin).await.1;
    assert_eq!(html.matches("0 match joué sur 1 requis").count(), 4);
    assert_eq!(html.matches("Forcer l'éligibilité").count(), 4);
    assert!(!html.contains("data-detail"), "pas de détail avant la création de la pré-saison");

    // Forçage d'éligibilité, puis annulation.
    let force = format!("{uri}/eligibilite/{}", teams[0]);
    assert_eq!(c.post(&force, &c.staff, "forcer=1").await.0, StatusCode::FORBIDDEN);
    assert_eq!(c.post(&force, &c.admin, "forcer=1").await, (StatusCode::SEE_OTHER, uri.clone()));
    assert!(c.get(&uri, &c.admin).await.1.contains("éligibilité forcée"));
    assert_eq!(c.post(&force, &c.admin, "forcer=0").await.0, StatusCode::SEE_OTHER);
    assert!(!c.get(&uri, &c.admin).await.1.contains("éligibilité forcée"));

    // Proposition : préremplit les listes, n'écrit rien. Sans match joué, les équipes éligibles restent à placer.
    sqlx::query("update seasons set preseason_required = false where id = $1").bind(season).execute(&c.db).await.unwrap();
    let (st, html) = c.get(&format!("{uri}?taille_{}=2&taille_{}=2", divs[0], divs[1]), &c.admin).await;
    assert_eq!(st, StatusCode::OK);
    assert!(html.contains("Proposition appliquée") && html.contains("Aucune équipe non éligible"));
    let placed: i64 =
        c.scalar("select count(*) from season_teams where season_id = $1 and division_id is not null", season).await;
    assert_eq!(placed, 0, "jamais de placement sans validation");
    let (st, html) = c.get(&format!("{uri}?taille_{}=0&taille_{}=2", divs[0], divs[1]), &c.admin).await;
    assert!(st == StatusCode::BAD_REQUEST && html.contains("taille de division invalide"));

    // Panneau de détail, après création de la pré-saison.
    assert_eq!(
        c.post(&format!("/admin/saisons/{season}/pre-saison/rondes/1"), &c.admin, "op=generer").await.0,
        StatusCode::SEE_OTHER
    );
    let (st, html) = c.get(&format!("{uri}?equipe={}", teams[0]), &c.admin).await;
    assert_eq!(st, StatusCode::OK);
    assert!(html.contains("data-detail") && html.contains("Matchs de pré-saison") && html.contains("Ronde 1"));
    assert!(html.contains("Roster actuel") && html.contains("<li>T0-0</li>"));

    // Pas d'IDOR : équipe d'une autre saison.
    let (other, _) = c.season(&[]).await;
    let stranger = c.registered(other, "Ailleurs", 4).await;
    assert_eq!(c.get(&format!("{uri}?equipe={stranger}"), &c.admin).await.0, StatusCode::NOT_FOUND);
    assert_eq!(c.post(&format!("{uri}/eligibilite/{stranger}"), &c.admin, "forcer=1").await.0, StatusCode::NOT_FOUND);
    let forced: bool = c.scalar("select preseason_forced from season_teams where id = $1", stranger).await;
    assert!(!forced);

    // Roster sous le minimum : pas de bouton, refus côté serveur.
    let small = c.registered(season, "Petite", 3).await;
    let html = c.get(&uri, &c.admin).await.1;
    assert!(!html.contains(&format!("eligibilite/{small}")));
    let (st, html) = c.post(&format!("{uri}/eligibilite/{small}"), &c.admin, "forcer=1").await;
    assert!(st == StatusCode::BAD_REQUEST && html.contains("ne contourne pas le minimum de 4 joueurs"));
    let forced: bool = c.scalar("select preseason_forced from season_teams where id = $1", small).await;
    assert!(!forced);
}
