//! Back-office de la pré-saison (#25) : configuration sur la page de la saison, semaines (#225), proposition, éligibilité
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

    /// Saison (inscriptions ouvertes, premier lundi 2099-01-05) et ses divisions.
    async fn season(&self, divisions: &[&str]) -> (Uuid, Vec<Uuid>) {
        let league: Uuid =
            self.scalar("insert into leagues (organization_id, name) values ($1, 'L') returning id", self.org).await;
        let season: Uuid = sqlx::query_scalar(
            "insert into seasons (organization_id, league_id, name, first_monday, status)
             values ($1, $2, 'Saison 1', '2099-01-05', 'registration') returning id",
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

/// Dates lointaines : une semaine finie n'accepte plus de brouillon, le test ne doit pas dépendre du jour.
const CONFIG: &str = "enabled=1&rounds=2&first_monday=2098-12-01&required=1&min_matches=";

/// Cartes imposées d'une semaine, telles que le formulaire les envoie.
fn maps() -> String {
    (1..=7).map(|n| format!("mode_{n}=SZ&stage_{n}=scorch-gorge")).collect::<Vec<_>>().join("&")
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn configuration_et_semaines(db: PgPool) {
    let c = setup(db).await;
    let (season, _) = c.season(&["Alpha"]).await;
    for name in ["A", "B", "C", "D", "E"] {
        c.registered(season, name, 4).await;
    }
    let page = format!("/admin/saisons/{season}");
    let config = format!("{page}/pre-saison");
    let weeks = format!("{config}/semaines");

    assert_eq!(c.post(&config, &c.staff, CONFIG).await.0, StatusCode::FORBIDDEN);
    assert_eq!(c.post(&format!("/admin/saisons/{}/pre-saison", Uuid::new_v4()), &c.admin, CONFIG).await.0, StatusCode::NOT_FOUND);
    let html = c.get(&page, &c.admin).await.1;
    assert!(html.contains(r#"name="rounds" type="number" min="1" max="16" value="4""#), "4 semaines par défaut : {html}");
    assert!(c.get(&config, &c.admin).await.1.contains("n'est pas activée"));

    // Validation : un lundi, avant la saison régulière.
    let (st, html) = c.post(&config, &c.admin, "enabled=1&rounds=2&first_monday=2098-12-02").await;
    assert!(st == StatusCode::BAD_REQUEST && html.contains("commence un lundi"));
    let (st, html) = c.post(&config, &c.admin, "enabled=1&rounds=deux&first_monday=2098-12-01").await;
    assert!(st == StatusCode::BAD_REQUEST && html.contains("nombres entiers"));
    for rounds in ["0", "17", "2147483647"] {
        let (st, html) = c.post(&config, &c.admin, &format!("enabled=1&rounds={rounds}&first_monday=2098-12-01")).await;
        assert!(st == StatusCode::BAD_REQUEST && html.contains("entre 1 et 16"), "{rounds} semaines");
    }
    for min in ["3", "-1"] {
        let (st, html) =
            c.post(&config, &c.admin, &format!("enabled=1&rounds=2&first_monday=2098-12-01&min_matches={min}")).await;
        assert!(st == StatusCode::BAD_REQUEST && html.contains("compris entre 0 et le nombre de semaines"), "minimum {min}");
    }
    // 2 semaines à partir du 29/12 : la seconde déborderait sur la saison régulière (05/01).
    let (st, html) = c.post(&config, &c.admin, "enabled=1&rounds=2&first_monday=2098-12-29").await;
    assert!(st == StatusCode::BAD_REQUEST && html.contains("au plus tard au début de la saison régulière"));

    assert_eq!(c.post(&config, &c.admin, CONFIG).await, (StatusCode::SEE_OTHER, page.clone()));
    assert!(c.get(&page, &c.admin).await.1.contains("Vide : 1 (⌈semaines / 2⌉)"));

    // Semaines créées à la demande, pour préparer les cartes ; sans premier seeding, le refus est expliqué.
    assert!(c.get(&config, &c.admin).await.1.contains("Créer les semaines"));
    assert_eq!(c.post(&weeks, &c.admin, "").await, (StatusCode::SEE_OTHER, config.clone()));
    assert_eq!(c.get(&config, &c.admin).await.1.matches("À venir").count(), 2);
    let (st, html) = c.post(&format!("{weeks}/1/generer"), &c.admin, "").await;
    assert!(st == StatusCode::BAD_REQUEST && html.contains("le premier seeding n&#39;est pas enregistré"), "{html}");
    let teams: Vec<Uuid> =
        sqlx::query_scalar("select id from season_teams where season_id = $1").bind(season).fetch_all(&c.db).await.unwrap();
    splat_db::seeding::save_first_seeding(&c.db, season, &teams, &[2, 3]).await.unwrap();

    // Admin seulement, lecture comprise : intentions et repos sont réservés.
    let swap = format!("team_a={}&team_b={}", teams[0], teams[4]);
    for (uri, form) in [
        (weeks.clone(), ""),
        (format!("{weeks}/1"), &*maps()),
        (format!("{weeks}/1/generer"), ""),
        (format!("{weeks}/1/publier"), "confirm=1"),
        (format!("{weeks}/1/echanger"), &swap),
    ] {
        assert_eq!(c.post(&uri, &c.staff, form).await.0, StatusCode::FORBIDDEN, "{uri}");
        let (st, to) = c.post(&uri, "", form).await;
        assert!(st.is_redirection() && to.starts_with("/auth/discord"), "{uri} : {to}");
    }
    for uri in [&config, &format!("{weeks}/1")] {
        assert_eq!(c.get(uri, &c.staff).await.0, StatusCode::FORBIDDEN);
    }

    // Brouillon, avec intentions et repos.
    assert_eq!(c.post(&format!("{weeks}/1/generer"), &c.admin, "").await, (StatusCode::SEE_OTHER, format!("{config}#semaine-1")));
    let html = c.get(&config, &c.admin).await.1;
    for e in ["Brouillon</span>", "Au repos", "Refaire le brouillon", "Publier la semaine 1", "à définir"] {
        assert!(html.contains(e), "{e} absent de {html}");
    }
    assert!(html.contains("Confirmer le niveau") || html.contains("Tester la limite"));
    let (st, html) = c.post(&format!("{weeks}/1/echanger"), &c.admin, "team_a=&team_b=").await;
    assert!(st == StatusCode::BAD_REQUEST && html.contains("Choisissez les deux équipes"));
    let (st, html) = c.post(&format!("{weeks}/1/echanger"), &c.admin, &format!("team_a={0}&team_b={0}", teams[0])).await;
    assert!(st == StatusCode::BAD_REQUEST && html.contains("échange impossible"));

    // Publication : confirmation, puis cartes, imposées seulement.
    let publish = format!("{weeks}/1/publier");
    let (st, html) = c.post(&publish, &c.admin, "").await;
    assert!(st == StatusCode::BAD_REQUEST && html.contains("Cochez la case de confirmation"));
    let (st, html) = c.post(&publish, &c.admin, "confirm=1").await;
    assert!(st == StatusCode::BAD_REQUEST && html.contains("cartes imposées de la semaine non définies"));
    let html = c.get(&format!("{weeks}/1"), &c.admin).await.1;
    assert!(!html.contains("map_mode") && !html.contains("bans_per_turn") && html.contains("pas de pick/ban"), "{html}");
    let pickban = format!("{}&map_mode=pickban&game0_stage=scorch-gorge&bans_per_turn=1&pool_all_SZ=1", maps());
    let (st, html) = c.post(&format!("{weeks}/1"), &c.admin, &pickban).await;
    assert!(st == StatusCode::BAD_REQUEST && html.contains("pas de pick/ban en pré-saison"));
    let saved = c.post(&format!("{weeks}/1"), &c.admin, &maps()).await;
    assert_eq!(saved, (StatusCode::SEE_OTHER, format!("{config}?saved=1")));
    assert_eq!(c.get(&format!("{weeks}/9"), &c.admin).await.0, StatusCode::NOT_FOUND);
    let done = c.post(&publish, &c.admin, "confirm=1").await;
    assert_eq!(done, (StatusCode::SEE_OTHER, format!("{config}?publiee=1#semaine-1")));
    let html = c.get(&config, &c.admin).await.1;
    assert!(html.contains("Publiée</span>") && html.contains("À planifier") && !html.contains("Publier la semaine 1"));
    let (st, html) = c.post(&format!("{weeks}/1/generer"), &c.admin, "").await;
    assert!(st == StatusCode::BAD_REQUEST && html.contains("déjà publiée"));
    let (st, html) = c.post(&format!("{weeks}/2/publier"), &c.admin, "confirm=1").await;
    assert!(st == StatusCode::BAD_REQUEST && html.contains("rien à publier"));
    assert_eq!(c.post(&format!("{weeks}/1/autre"), &c.admin, "").await.0, StatusCode::NOT_FOUND);

    // Échange après publication, puis refus une fois un match planifié.
    let (rest, a): (Uuid, Uuid) = sqlx::query_as(
        "select b.season_team_id, m.team_a_id from preseason_byes b join matches m on m.week_id = b.week_id limit 1",
    )
    .fetch_one(&c.db)
    .await
    .unwrap();
    let swap = format!("team_a={a}&team_b={rest}");
    assert_eq!(c.post(&format!("{weeks}/1/echanger"), &c.admin, &swap).await.0, StatusCode::SEE_OTHER);
    let resting: Uuid = c.scalar("select season_team_id from preseason_byes where organization_id = $1", c.org).await;
    assert_eq!(resting, a);
    sqlx::query("update matches set status = 'scheduled', scheduled_at = '2098-12-03'").execute(&c.db).await.unwrap();
    let (st, html) = c.post(&format!("{weeks}/1/echanger"), &c.admin, &swap).await;
    assert!(st == StatusCode::BAD_REQUEST && html.contains("déjà planifié ou joué"));

    // En cours : la durée change, pas le premier lundi ; une semaine publiée ne part pas, la désactivation est refusée.
    assert_eq!(c.post(&config, &c.admin, "enabled=1&rounds=3&first_monday=2098-12-01").await.0, StatusCode::SEE_OTHER);
    assert!(c.get(&config, &c.admin).await.1.contains("Semaine 3"));
    // Semaine 3 en brouillon : retirée seulement après confirmation.
    assert_eq!(c.post(&format!("{weeks}/3/generer"), &c.admin, "").await.0, StatusCode::SEE_OTHER);
    let shorter = "enabled=1&rounds=2&first_monday=2098-12-01&required=1&min_matches=1";
    let (st, html) = c.post(&config, &c.admin, shorter).await;
    assert!(st == StatusCode::CONFLICT && html.contains("brouillon non publié de la semaine 3"), "{html}");
    for field in [r#"name="rounds" value="2""#, r#"name="required" value="1""#, r#"name="min_matches" value="1""#, "drop_drafts"]
    {
        assert!(html.contains(field), "{field}");
    }
    assert!(c.get(&config, &c.admin).await.1.contains("Semaine 3"), "rien ne change avant");
    assert_eq!(c.post(&config, &c.admin, &format!("{shorter}&drop_drafts=1")).await.0, StatusCode::SEE_OTHER);
    assert!(!c.get(&config, &c.admin).await.1.contains("Semaine 3"));
    let (st, html) = c.post(&config, &c.admin, "enabled=1&rounds=3&first_monday=2098-12-08").await;
    assert!(st == StatusCode::BAD_REQUEST && html.contains("le premier lundi ne change plus"));
    let (st, html) = c.post(&config, &c.admin, "").await;
    assert!(st == StatusCode::BAD_REQUEST && html.contains("ne peut plus être désactivée"));

    // Saison démarrée : configuration refusée.
    sqlx::query("update seasons set status = 'running' where id = $1").bind(season).execute(&c.db).await.unwrap();
    let (st, html) = c.post(&config, &c.admin, "enabled=1&rounds=2&first_monday=2098-12-01&min_matches=2").await;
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
         values ($1, $2, 'Ailleurs', '2099-01-05', 'registration') returning id",
    )
    .bind(org)
    .bind(league)
    .fetch_one(&c.db)
    .await
    .unwrap();
    let base = format!("/admin/saisons/{season}");
    assert_eq!(c.post(&format!("{base}/pre-saison"), &c.admin, CONFIG).await.0, StatusCode::NOT_FOUND);
    for path in ["", "/semaines", "/semaines/1", "/semaines/1/generer"] {
        assert_eq!(c.post(&format!("{base}/pre-saison{path}"), &c.admin, "").await.0, StatusCode::NOT_FOUND, "{path}");
    }
    assert_eq!(c.get(&format!("{base}/pre-saison"), &c.admin).await.0, StatusCode::NOT_FOUND);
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
    splat_db::seeding::save_first_seeding(&c.db, season, &teams, &[2, 2]).await.unwrap();
    let weeks = format!("/admin/saisons/{season}/pre-saison/semaines");
    for (path, form) in [("", ""), ("/1", &*maps()), ("/1/generer", ""), ("/1/publier", "confirm=1")] {
        assert_eq!(c.post(&format!("{weeks}{path}"), &c.admin, form).await.0, StatusCode::SEE_OTHER, "{path}");
    }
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
