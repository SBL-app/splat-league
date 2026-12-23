//! Back-office de la pré-saison : configuration sur la page de la saison (#25), semaines (#225), écran de seeding (#224).
//! Base jetable, pas d'appel Discord.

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
const CONFIG: &str = "enabled=1&rounds=2&first_monday=2098-12-01&min_matches=";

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
    splat_db::seeding::save_first_seeding(&c.db, season, &teams, &[2, 3], None).await.unwrap();

    // Page de la saison, semaines et seeding liés entre eux.
    let seeding = format!("{page}/placement");
    for (from, to) in [(&page, [&config, &seeding]), (&config, [&page, &seeding]), (&seeding, [&page, &config])] {
        let html = c.get(from, &c.admin).await.1;
        assert!(to.iter().all(|t| html.contains(&format!("href=\"{t}\""))), "{from} → {to:?}");
    }

    // Admin seulement, lecture comprise : intentions et repos sont réservés.
    let swap = format!("team_a={}&team_b={}", teams[0], teams[4]);
    for (uri, form) in [
        (weeks.clone(), ""),
        (format!("{weeks}/1"), &*maps()),
        (format!("{weeks}/1/generer"), ""),
        (format!("{weeks}/1/publier"), ""),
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

    // Publication : cartes d'abord, imposées seulement ; pas de fenêtre de confirmation sans elles.
    assert!(!c.get(&config, &c.admin).await.1.contains("popovertarget=\"publier-1\""));
    let publish = format!("{weeks}/1/publier");
    let (st, html) = c.post(&publish, &c.admin, "").await;
    assert!(st == StatusCode::BAD_REQUEST && html.contains("cartes imposées de la semaine non définies"));
    let html = c.get(&format!("{weeks}/1"), &c.admin).await.1;
    assert!(!html.contains("map_mode") && !html.contains("bans_per_turn") && html.contains("pas de pick/ban"), "{html}");
    let pickban = format!("{}&map_mode=pickban&game0_stage=scorch-gorge&bans_per_turn=1&pool_all_SZ=1", maps());
    let (st, html) = c.post(&format!("{weeks}/1"), &c.admin, &pickban).await;
    assert!(st == StatusCode::BAD_REQUEST && html.contains("pas de pick/ban en pré-saison"));
    let (st, html) = c.post(&format!("{weeks}/1"), &c.admin, &(maps() + "&op=generer")).await;
    assert!(
        st == StatusCode::OK && html.contains("Cartes tirées au hasard") && html.matches("scorch-gorge\" selected").count() <= 1
    );
    assert_eq!(c.scalar::<i64>("select count(*) from week_games where $1::uuid is not null", season).await, 0);
    let saved = c.post(&format!("{weeks}/1"), &c.admin, &maps()).await;
    assert_eq!(saved, (StatusCode::SEE_OTHER, format!("{config}?saved=1")));
    assert_eq!(c.get(&format!("{weeks}/9"), &c.admin).await.0, StatusCode::NOT_FOUND);
    let html = c.get(&config, &c.admin).await.1;
    for e in ["popovertarget=\"publier-1\"", "Les 2 matchs proposés", "est annoncée au repos", "seeding de départ est figé"] {
        assert!(html.contains(e), "{e} absent de {html}");
    }
    let done = c.post(&publish, &c.admin, "").await;
    assert_eq!(done, (StatusCode::SEE_OTHER, format!("{config}?publiee=1#semaine-1")));
    let html = c.get(&config, &c.admin).await.1;
    assert!(html.contains("Publiée</span>") && html.contains("À planifier") && !html.contains("Publier la semaine 1"));
    let (st, html) = c.post(&format!("{weeks}/1/generer"), &c.admin, "").await;
    assert!(st == StatusCode::BAD_REQUEST && html.contains("déjà publiée"));
    let (st, html) = c.post(&format!("{weeks}/2/publier"), &c.admin, "").await;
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
    let shorter = "enabled=1&rounds=2&first_monday=2098-12-01&min_matches=1";
    let (st, html) = c.post(&config, &c.admin, shorter).await;
    assert!(st == StatusCode::CONFLICT && html.contains("brouillon non publié de la semaine 3"), "{html}");
    for field in [r#"name="rounds" value="2""#, r#"name="min_matches" value="1""#, "drop_drafts"] {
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
    assert_eq!(
        c.post(&format!("{base}/placement"), &c.admin, &format!("vue=apres&op=forcer:{st}")).await.0,
        StatusCode::NOT_FOUND
    );
    let rounds: Option<i32> = c.scalar("select preseason_rounds from seasons where id = $1", season).await;
    assert_eq!(rounds, None);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn seeding_avant_puis_apres(db: PgPool) {
    let c = setup(db).await;
    let (season, _) = c.season(&["Division 1"]).await;
    let mut t = vec![];
    for i in 0..4 {
        t.push(c.registered(season, &format!("T{i}"), 4).await);
    }
    let uri = format!("/admin/saisons/{season}/placement");
    assert_eq!(c.post(&format!("/admin/saisons/{season}/pre-saison"), &c.admin, CONFIG).await.0, StatusCode::SEE_OTHER);
    let form = |vue: &str, html: &str, divisions: &[&[Uuid]], op: &str| {
        let version = html.split(r#"name="version" value=""#).nth(1).unwrap().split('"').next().unwrap();
        let lines: String =
            divisions.iter().map(|d| format!("&l=division{}", d.iter().map(|t| format!("&l={t}")).collect::<String>())).collect();
        format!("vue={vue}&version={version}{lines}&op={op}")
    };
    let position = |html: &str, t: Uuid| html.find(&format!("id=\"e-{t}")).unwrap();

    // Premier seeding : aucune saison précédente, tout est à placer. Le second attend l'enregistrement.
    let html = c.get(&uri, &c.admin).await.1;
    assert!(html.contains("4 équipes à placer") && html.contains("Rien n'est encore enregistré"));
    assert!(!html.contains("vue=apres") && !html.contains("Enregistrer la répartition"));
    let html = c.post(&uri, &c.admin, &form("avant", &html, &[&[]], "tout-placer")).await.1;
    assert!(html.contains(r#"class="seeding-count">4 équipes"#) && html.contains("data-modified"));
    let (st, _) = c.post(&uri, &c.admin, &form("avant", &html, &[&t], "valider")).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "le premier seeding ne place personne");
    let save = form("avant", &html, &[&t[..2], &t[2..]], "enregistrer");
    assert_eq!(c.post(&uri, &c.admin, &save).await, (StatusCode::SEE_OTHER, format!("{uri}?vue=avant&saved=1")));
    let seeds: Vec<Uuid> = sqlx::query_scalar("select id from season_teams where season_id = $1 order by preseason_seed")
        .bind(season)
        .fetch_all(&c.db)
        .await
        .unwrap();
    assert_eq!(seeds, t);

    // Semaine 1 publiée : figé ; le classement actuel est montré, sans aucune écriture possible.
    let weeks = format!("/admin/saisons/{season}/pre-saison/semaines");
    for (path, form) in [("", ""), ("/1", &*maps()), ("/1/generer", ""), ("/1/publier", "")] {
        assert_eq!(c.post(&format!("{weeks}{path}"), &c.admin, form).await.0, StatusCode::SEE_OTHER, "{path}");
    }
    let html = c.get(&format!("{uri}?vue=apres"), &c.admin).await.1;
    assert!(
        html.contains("Lecture seule : la répartition en divisions s'ouvrira à la publication de la semaine 2, la dernière de la pré-saison, ou à la fin")
            && !html.contains("seeding-form")
            && !html.contains("à ajouter à la pré-saison")
            && html.contains("Prévue 1re, D1 · actuelle 1re")
            && html.contains("Sans résultat")
    );
    assert_eq!(html.matches(r#"seeding-warn">Non éligible : 0 match joué sur 1 requis</small>"#).count(), 4);
    let (st, html) = c.post(&uri, &c.admin, &save).await;
    assert!(st == StatusCode::CONFLICT && html.contains("premier seeding figé"));

    for op in ["valider", "confirmer", &format!("forcer:{}", t[0])] {
        let (st, page) = c.post(&uri, &c.admin, &form("apres", r#"name="version" value="""#, &[&t], op)).await;
        assert!(st == StatusCode::CONFLICT && page.contains("la répartition en divisions s&#39;ouvre à la publication"), "{op}");
    }
    let placed: i64 = c.scalar("select count(division_id) from season_teams where season_id = $1", season).await;
    assert_eq!(placed, 0);

    // Équipe absente du seeding : l'avertissement du brouillon mène à l'écran 1.
    let ready = c.registered(season, "Prête", 4).await;
    assert_eq!(c.post(&format!("{weeks}/2/generer"), &c.admin, "").await.0, StatusCode::SEE_OTHER);
    let page = c.get(&format!("/admin/saisons/{season}/pre-saison"), &c.admin).await.1;
    assert!(page.contains(&format!(r#"premier seeding : Prête — <a href="{uri}?vue=avant">"#)), "{page}");
    sqlx::query("delete from season_teams where id = $1").bind(ready).execute(&c.db).await.unwrap();

    // Équipe tardive : l'écran s'ouvre sur l'ajout, sans rien déplier. Insérée à la place choisie, une seule fois.
    let late = c.registered(season, "Tardive", 3).await;
    let html = c.get(&uri, &c.admin).await.1;
    assert!(html.contains("1 équipe à ajouter à la pré-saison") && !html.contains("seeding-form"));
    let section = html.split(r#"id="ajouts""#).nth(1).unwrap().split("</form>").next().unwrap();
    assert!(section.contains("Tardive") && !section.contains("<details"), "rien à déplier");
    assert!(html.contains("Ajouter à la pré-saison<") && html.contains("2e, avant T1"));
    assert!(html.find("à ajouter à la pré-saison").unwrap() < html.find(r#"id="liste""#).unwrap(), "en haut de l'écran");
    let compare = c.get(&format!("{uri}?vue=apres"), &c.admin).await.1;
    assert!(compare.contains("1 équipe à ajouter à la pré-saison") && compare.contains("ouvrir le seeding de départ"));
    let insert = form("avant", &html, &[], "inserer") + &format!("&equipe={late}&position=1:2");
    assert_eq!(c.post(&uri, &c.staff, &insert).await.0, StatusCode::FORBIDDEN);
    let added = format!("{uri}?vue=avant&ajout={late}");
    assert_eq!(c.post(&uri, &c.admin, &insert).await, (StatusCode::SEE_OTHER, added.clone()));
    assert_eq!(c.post(&uri, &c.admin, &insert).await.0, StatusCode::SEE_OTHER, "double clic");
    let page = c.get(&added, &c.admin).await.1;
    assert!(page.contains("2e, Division 1") && page.contains("elle ne jouera pas avant d'en avoir 4"), "{page}");
    // Le brouillon de la semaine 2 date d'avant l'ajout ; la semaine 1, publiée, n'est pas concernée.
    let link =
        format!(r#"<a href="/admin/saisons/{season}/pre-saison#semaine-2">Refaites le brouillon de la semaine 2</a> pour en"#);
    assert!(page.contains(&link) && page.matches("Refaites le brouillon").count() == 1, "{page}");
    assert!(!c.get(&uri, &c.admin).await.1.contains("Refaites le brouillon"), "seulement après l'ajout");
    let (st, html) = c.post(&uri, &c.admin, &insert.replace("1:2", "2:1")).await;
    assert!(st == StatusCode::CONFLICT && html.contains("a été modifié"));
    assert!(position(&html, late) < position(&html, t[1]));
    assert_eq!(c.post(&uri, &c.admin, &insert.replace("1:2", "x")).await.0, StatusCode::BAD_REQUEST);

    // Place corrigée depuis le détail de l'équipe, puis remise ; rien en haut de l'écran, seule la tardive est signalée.
    assert!(!html.contains(r#"id="ajouts""#) && html.matches("place modifiable</span>").count() == 1);
    let detail = |id: Uuid| html.split(&format!("<section id=\"detail-{id}")).nth(1).unwrap().split("</section>").next().unwrap();
    assert!(detail(late).contains("Déplacer à cette place<") && !detail(t[0]).contains("Déplacer à cette place"));
    let moved = form("avant", &html, &[], "inserer") + &format!("&equipe={late}&position=2:3");
    assert_eq!(c.post(&uri, &c.admin, &moved).await.0, StatusCode::SEE_OTHER);
    let html = c.get(&uri, &c.admin).await.1;
    assert!(position(&html, late) > position(&html, t[3]));
    let back = form("avant", &html, &[], "inserer") + &format!("&equipe={late}&position=1:2");
    assert_eq!(c.post(&uri, &c.admin, &back).await.0, StatusCode::SEE_OTHER);
    let html = c.get(&uri, &c.admin).await.1;
    let initial = form("avant", &html, &[], "inserer") + &format!("&equipe={}&position=2:3", t[0]);
    let (st, page) = c.post(&uri, &c.admin, &initial).await;
    assert!(st == StatusCode::BAD_REQUEST && page.contains("sa place ne peut plus être modifiée"));

    // Résultat inattendu : T3 bat son adversaire de la semaine 1.
    sqlx::query(
        "with m as (update matches set status = 'validated' where $1 in (team_a_id, team_b_id)
                    and week_id = (select id from weeks where kind = 'preseason' and index = 1) returning *)
         insert into games (organization_id, match_id, number, mode, stage, winner)
         select organization_id, id, n, 'SZ', 'scorch-gorge', case when team_a_id = $1 then 'A' else 'B' end
         from m, generate_series(1, 4) n",
    )
    .bind(t[3])
    .execute(&c.db)
    .await
    .unwrap();

    // Complétée, elle joue la semaine 2, la dernière : sa place se fige et la répartition s'ouvre.
    let user: Uuid =
        c.scalar("insert into users (discord_id, discord_username) values ($1::text, 'renfort') returning id", late).await;
    sqlx::query("insert into roster_entries (organization_id, season_id, season_team_id, user_id) values ($1, $2, $3, $4)")
        .bind(c.org)
        .bind(season)
        .bind(late)
        .bind(user)
        .execute(&c.db)
        .await
        .unwrap();
    // Cinq équipes : à égalité de repos, celle de la semaine 2 dépend des identifiants, aléatoires. Un repos déjà pris par
    // la tardive garantit qu'elle joue.
    sqlx::query(
        "insert into preseason_byes (organization_id, week_id, season_team_id)
         select organization_id, id, $1 from weeks where kind = 'preseason' and index = 1",
    )
    .bind(late)
    .execute(&c.db)
    .await
    .unwrap();
    for (path, form) in [("/2", &*maps()), ("/2/generer", ""), ("/2/publier", "")] {
        assert_eq!(c.post(&format!("{weeks}{path}"), &c.admin, form).await.0, StatusCode::SEE_OTHER, "{path}");
    }
    let html = c.get(&format!("{uri}?vue=avant"), &c.admin).await.1;
    assert!(!html.contains("place modifiable</span>"));
    let html = c.get(&uri, &c.admin).await.1;
    assert!(html.contains("Classement actuel") && html.contains("restant à jouer ou à valider : <strong>3</strong>"), "{html}");
    assert!(html.contains("Ne démarre pas la saison.") && html.contains(r#"id="seeding-dirty""#));
    let detail = html.split(&format!("<section id=\"detail-{}", t[3])).nth(1).unwrap().split("</section>").next().unwrap();
    assert!(detail.contains("Résultats inattendus (1)") && detail.contains("Victoire 4-0") && detail.contains("match proposé"));
    assert!(detail.contains("Semaine 1") && html.contains("place(s) de mieux que prévu"));

    // Retour au classement prévu, puis forçage : la liste en cours est conservée, limites comprises.
    let moved = [&[t[3]][..], &[t[2], t[1], late, t[0]]];
    let html = c.post(&uri, &c.admin, &form("apres", &html, &moved, "base:prevu")).await.1;
    assert!(position(&html, t[0]) < position(&html, late) && position(&html, t[2]) < position(&html, t[3]));
    assert!(html.contains(r#"class="seeding-count">1 équipe<"#));
    let force = form("apres", &html, &moved, &format!("forcer:{}", t[0]));
    assert_eq!(c.post(&uri, &c.staff, &force).await.0, StatusCode::FORBIDDEN);
    let (st, html) = c.post(&uri, &c.admin, &force).await;
    assert!(st == StatusCode::OK && html.contains("Éligibilité forcée") && position(&html, t[3]) < position(&html, t[2]));
    let html = c.post(&uri, &c.admin, &form("apres", &html, &moved, &format!("annuler:{}", t[0]))).await.1;
    assert!(!html.contains("Éligibilité forcée"));

    // Roster sous le minimum : ni placé d'office ni forcé. Équipe d'une autre saison : introuvable.
    let small = c.registered(season, "Petite", 3).await;
    let html = c.get(&uri, &c.admin).await.1;
    assert!(!html.contains(&format!("forcer:{small}")) && position(&html, small) > html.find(r#"id="reste""#).unwrap());
    let (st, page) = c.post(&uri, &c.admin, &form("apres", &html, &moved, &format!("forcer:{small}"))).await;
    assert!(st == StatusCode::BAD_REQUEST && page.contains("ne contourne pas le minimum de 4 joueurs"));
    let (other, _) = c.season(&[]).await;
    let stranger = c.registered(other, "Ailleurs", 4).await;
    let (st, _) = c.post(&uri, &c.admin, &form("apres", &html, &moved, &format!("forcer:{stranger}"))).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Confirmation puis validation : la division manquante est créée.
    let page = c.post(&uri, &c.admin, &form("apres", &html, &moved, "valider")).await.1;
    assert!(page.contains("sera créée") && page.contains("Placées bien que non éligibles") && page.contains("Petite"));
    let (st, _) = c.post(&uri, &c.admin, &form("apres", &html, &moved, "confirmer")).await;
    assert_eq!(st, StatusCode::SEE_OTHER);
    let placed: Vec<(String, i64)> = sqlx::query_as(
        "select d.name, count(*) from season_teams st join divisions d on d.id = st.division_id group by d.name order by 1",
    )
    .fetch_all(&c.db)
    .await
    .unwrap();
    assert_eq!(placed, [("Division 1".to_string(), 1), ("Division 2".to_string(), 4)]);
}

/// Une équipe incomplète est acceptée dans le premier seeding, signalée, puis écartée du placement tant qu'elle l'est.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn equipe_incomplete_dans_le_premier_seeding(db: PgPool) {
    let c = setup(db).await;
    let (season, _) = c.season(&[]).await;
    let (a, b) = (c.registered(season, "A", 4).await, c.registered(season, "B", 4).await);
    let small = c.registered(season, "Petite", 3).await;
    let uri = format!("/admin/saisons/{season}/placement");
    assert_eq!(c.post(&format!("/admin/saisons/{season}/pre-saison"), &c.admin, CONFIG).await.0, StatusCode::SEE_OTHER);
    let html = c.get(&uri, &c.admin).await.1;
    let version = |html: &str| html.split(r#"name="version" value=""#).nth(1).unwrap().split('"').next().unwrap().to_string();
    let save = format!("vue=avant&version={}&l=division&l={a}&l={small}&l=division&l={b}&op=enregistrer", version(&html));
    assert_eq!(c.post(&uri, &c.admin, &save).await.0, StatusCode::SEE_OTHER);
    let seed: i32 = c.scalar("select preseason_seed from season_teams where id = $1", small).await;
    assert_eq!(seed, 2);
    let html = c.get(&format!("{uri}?vue=avant"), &c.admin).await.1;
    assert!(html.contains("3 joueurs sur 4 : ne jouera pas en l&#39;état"), "{html}");

    // Classement en lecture seule : elle garde sa place prévue.
    let html = c.get(&format!("{uri}?vue=apres"), &c.admin).await.1;
    let at = |t: Uuid| html.find(&format!("id=\"e-{t}")).unwrap();
    assert!(at(a) < at(small) && at(small) < at(b) && html.contains("ne jouera pas en l&#39;état"));

    // Dernière semaine publiée, répartition ouverte : à placer, D1 garde son autre équipe ; la forcer dans une division est refusé avant la confirmation.
    assert_eq!(c.post(&format!("/admin/saisons/{season}/pre-saison/semaines"), &c.admin, "").await.0, StatusCode::SEE_OTHER);
    sqlx::query("update weeks set published_at = now() where kind = 'preseason' and index = 2").execute(&c.db).await.unwrap();
    let html = c.get(&format!("{uri}?vue=apres"), &c.admin).await.1;
    let rest = html.find(r#"id="reste""#).unwrap();
    let at = |t: Uuid| html.find(&format!("id=\"e-{t}")).unwrap();
    assert!(at(a) < at(b) && at(b) < rest && rest < at(small));
    assert!(html.contains("3 joueurs sur 4 : pas plaçable en l&#39;état") && html.matches("1 équipe<").count() == 3);
    let form = format!("vue=apres&version={}&l=division&l={a}&l={small}&l=division&l={b}&op=valider", version(&html));
    let (st, page) = c.post(&uri, &c.admin, &form).await;
    assert!(st == StatusCode::BAD_REQUEST && page.contains("moins de 4 joueurs"));

    // Complétée, elle retrouve sa place prévue.
    let user: Uuid =
        c.scalar("insert into users (discord_id, discord_username) values ($1::text, 'renfort') returning id", a).await;
    sqlx::query("insert into roster_entries (organization_id, season_id, season_team_id, user_id) values ($1, $2, $3, $4)")
        .bind(c.org)
        .bind(season)
        .bind(small)
        .bind(user)
        .execute(&c.db)
        .await
        .unwrap();
    let html = c.get(&format!("{uri}?vue=apres"), &c.admin).await.1;
    let at = |t: Uuid| html.find(&format!("id=\"e-{t}")).unwrap();
    assert!(at(a) < at(small) && at(small) < at(b));
}

/// Division au calendrier généré : son équipe passée sous 4 joueurs n'empêche plus de valider les autres divisions.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn equipe_incomplete_d_une_division_verrouillee(db: PgPool) {
    let c = setup(db).await;
    let (season, d) = c.season(&["Division 1", "Division 2"]).await;
    let mut t = vec![];
    for i in 0..4 {
        t.push(c.registered(season, &format!("T{i}"), 4).await);
    }
    splat_db::second_seeding::validate_second_seeding(&c.db, season, &t, &[2, 2], None, jiff::Timestamp::now()).await.unwrap();
    splat_db::season::generate_division_schedule(&c.db, d[0]).await.unwrap();
    sqlx::query(
        "update roster_entries set left_at = now() where id = (select id from roster_entries where season_team_id = $1 limit 1)",
    )
    .bind(t[0])
    .execute(&c.db)
    .await
    .unwrap();
    let uri = format!("/admin/saisons/{season}/placement");
    let html = c.get(&uri, &c.admin).await.1;
    assert!(html.contains("reste dans sa division, calendrier généré") && !html.contains("pas plaçable"), "{html}");
    let version = html.split(r#"name="version" value=""#).nth(1).unwrap().split('"').next().unwrap();
    let form = |op: &str| {
        format!("vue=simple&version={version}&l=division&l={}&l={}&l=division&l={}&l=reste&l={}&op={op}", t[0], t[1], t[2], t[3])
    };
    let (st, html) = c.post(&uri, &c.admin, &form("valider")).await;
    assert!(st == StatusCode::OK && html.contains("Enregistrer cette répartition ?"), "{html}");
    assert_eq!(c.post(&uri, &c.admin, &form("confirmer")).await.0, StatusCode::SEE_OTHER);
    let unplaced: Option<Uuid> = c.scalar("select division_id from season_teams where id = $1", t[3]).await;
    assert_eq!(unplaced, None);
}
