//! File « à traiter » `/admin/a-traiter` : autorisation, filtre, actions, cloisonnement par organisation.

use std::collections::HashMap;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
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
    staff: String,
    member: String,
    org: Uuid,
}

struct Seeded {
    division: Uuid,
    disputed: Uuid,
    decision: Uuid,
    validated: Uuid,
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
    let org = new_org(&db, "guild1").await;
    let user: Uuid = sqlx::query_scalar("insert into users (discord_id, discord_username) values ('d1', 'alice') returning id")
        .fetch_one(&db)
        .await
        .unwrap();
    let now = jiff::Timestamp::now().as_millisecond();
    let cookie = |staff| {
        let s = SessionData { user_id: user, roles: Roles { admin: false, staff }, roles_checked_at: now };
        format!("__session={}", sign(&["test-secret".to_string()], &s))
    };
    let app = router(AppState::new(db.clone(), Config::parse(&env).unwrap()));
    Ctx { app, db, staff: cookie(true), member: cookie(false), org }
}

async fn new_org(db: &PgPool, guild: &str) -> Uuid {
    sqlx::query_scalar("insert into organizations (discord_guild_id, name) values ($1, 'Org') returning id")
        .bind(guild)
        .fetch_one(db)
        .await
        .unwrap()
}

impl Ctx {
    async fn req(&self, req: Request<Body>) -> (StatusCode, String) {
        let res = self.app.clone().oneshot(req).await.unwrap();
        let status = res.status();
        if status.is_redirection() {
            return (status, res.headers()["location"].to_str().unwrap().to_string());
        }
        (status, String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap())
    }

    async fn get(&self, uri: &str, cookie: &str) -> (StatusCode, String) {
        self.req(Request::get(uri).header("cookie", cookie).body(Body::empty()).unwrap()).await
    }

    async fn post(&self, uri: &str, cookie: &str, form: &str) -> (StatusCode, String) {
        let req = Request::post(uri)
            .header("cookie", cookie)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from(form.to_string()))
            .unwrap();
        self.req(req).await
    }

    async fn status(&self, m: Uuid) -> String {
        sqlx::query_scalar("select status::text from matches where id = $1").bind(m).fetch_one(&self.db).await.unwrap()
    }

    /// Division D1 de `org` avec trois matchs : contesté (litige ouvert), en décision du staff, validé 4-0.
    async fn seed(&self, org: Uuid, tag: &str) -> Seeded {
        let one = |sql: &'static str, binds: Vec<Uuid>, text: Option<String>| {
            let db = self.db.clone();
            async move {
                let mut q = sqlx::query_scalar::<_, Uuid>(sql);
                for b in binds {
                    q = q.bind(b);
                }
                if let Some(t) = text {
                    q = q.bind(t);
                }
                q.fetch_one(&db).await.unwrap()
            }
        };
        let league = one("insert into leagues (organization_id, name) values ($1, 'L') returning id", vec![org], None).await;
        let season = one(
            "insert into seasons (organization_id, league_id, name, status, first_monday) values ($1, $2, 'S1', 'running', '2027-01-04') returning id",
            vec![org, league],
            None,
        )
        .await;
        let division = one(
            "insert into divisions (organization_id, season_id, rank, name) values ($1, $2, 1, 'Division 1') returning id",
            vec![org, season],
            None,
        )
        .await;
        let week = one(
            "insert into weeks (organization_id, division_id, index, starts_at, ends_at, kind)
             values ($1, $2, 1, '2027-01-04T00:00:00Z', '2027-01-10T23:59:59Z', 'regular') returning id",
            vec![org, division],
            None,
        )
        .await;
        let mut teams = vec![];
        for n in ["Alpha", "Bravo"] {
            let t = one(
                "insert into teams (organization_id, name) values ($1, $2) returning id",
                vec![org],
                Some(format!("{n}{tag}")),
            )
            .await;
            teams.push(
                one(
                    "insert into season_teams (organization_id, season_id, team_id, division_id) values ($1, $2, $3, $4) returning id",
                    vec![org, season, t, division],
                    None,
                )
                .await,
            );
        }
        let mut ids = vec![];
        for status in ["disputed", "staff_decision", "validated"] {
            let m = sqlx::query_scalar::<_, Uuid>(
                "insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id, kind, status, scheduled_at)
                 values ($1, $2, $3, $3, $4, $5, 'regular', $6::match_status, '2027-01-06T20:00:00Z') returning id",
            )
            .bind(org)
            .bind(division)
            .bind(week)
            .bind(teams[0])
            .bind(teams[1])
            .bind(status)
            .fetch_one(&self.db)
            .await
            .unwrap();
            if status != "staff_decision" {
                for n in 1..=4 {
                    sqlx::query("insert into games (organization_id, match_id, number, mode, stage, winner) values ($1, $2, $3, 'SZ', 'scorch-gorge', 'A')")
                        .bind(org)
                        .bind(m)
                        .bind(n)
                        .execute(&self.db)
                        .await
                        .unwrap();
                }
            }
            ids.push(m);
        }
        let user: Uuid = sqlx::query_scalar("select id from users where discord_id = 'd1'").fetch_one(&self.db).await.unwrap();
        sqlx::query(
            "insert into disputes (organization_id, match_id, opened_by, reason) values ($1, $2, $3, 'le score est faux')",
        )
        .bind(org)
        .bind(ids[0])
        .bind(user)
        .execute(&self.db)
        .await
        .unwrap();
        Seeded { division, disputed: ids[0], decision: ids[1], validated: ids[2] }
    }
}

const GAMES_4_0: &str = "mode_1=SZ&stage_1=scorch-gorge&winner_1=B&mode_2=SZ&stage_2=scorch-gorge&winner_2=B&mode_3=SZ&stage_3=scorch-gorge&winner_3=B&mode_4=SZ&stage_4=scorch-gorge&winner_4=B";

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn non_staff_refuse_anonyme_redirige(db: PgPool) {
    let c = setup(db).await;
    let s = c.seed(c.org, "").await;
    let m = s.disputed;
    for uri in ["/admin/a-traiter".to_string(), format!("/admin/a-traiter/{m}")] {
        assert_eq!(c.get(&uri, &c.member).await.0, StatusCode::FORBIDDEN, "GET {uri}");
        assert_eq!(c.get(&uri, "").await.0, StatusCode::SEE_OTHER, "GET {uri}");
    }
    for action in ["valider", "score", "forfait"] {
        let uri = format!("/admin/a-traiter/{m}/{action}");
        assert_eq!(c.post(&uri, &c.member, "resolution=ok&loser=A").await.0, StatusCode::FORBIDDEN, "POST {uri}");
        assert_eq!(c.post(&uri, "", "resolution=ok&loser=A").await.0, StatusCode::SEE_OTHER, "POST {uri}");
    }
    assert_eq!(c.status(m).await, "disputed");
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn file_filtre_et_lien_entete(db: PgPool) {
    let c = setup(db).await;
    let s = c.seed(c.org, "").await;
    let (st, html) = c.get("/admin/a-traiter", &c.staff).await;
    assert_eq!(st, StatusCode::OK);
    for needle in [
        "Litiges (1)",
        "Décisions du staff (1)",
        "le score est faux",
        "Alpha contre Bravo",
        "Alpha 4 – 0 Bravo",
        "Match planifié mais non joué",
        "À traiter (2)",
    ] {
        assert!(html.contains(needle), "{needle}\n{html}");
    }
    // Filtre : division existante, division inconnue (vide), « toutes ».
    let (_, d1) = c.get(&format!("/admin/a-traiter?division={}", s.division), &c.staff).await;
    assert!(d1.contains("Litiges (1)"));
    let (_, other) = c.get(&format!("/admin/a-traiter?division={}", Uuid::new_v4()), &c.staff).await;
    assert!(other.contains("Litiges (0)") && other.contains("Décisions du staff (0)"));
    assert!(c.get("/admin/a-traiter?division=toutes", &c.staff).await.1.contains("Litiges (1)"));
    assert_eq!(c.get("/admin/a-traiter?division=zzz", &c.staff).await.0, StatusCode::NOT_FOUND);
    // Défaut : divisions dont l'utilisateur est référent (ici une division sans élément).
    let league: Uuid = sqlx::query_scalar("select league_id from seasons limit 1").fetch_one(&c.db).await.unwrap();
    let season2: Uuid = sqlx::query_scalar("insert into seasons (organization_id, league_id, name, status, first_monday) values ($1, $2, 'S2', 'running', '2027-06-07') returning id")
        .bind(c.org).bind(league).fetch_one(&c.db).await.unwrap();
    let div2: Uuid = sqlx::query_scalar(
        "insert into divisions (organization_id, season_id, rank, name) values ($1, $2, 1, 'Autre') returning id",
    )
    .bind(c.org)
    .bind(season2)
    .fetch_one(&c.db)
    .await
    .unwrap();
    sqlx::query(
        "insert into division_staff (organization_id, division_id, user_id) select $1, $2, id from users where discord_id = 'd1'",
    )
    .bind(c.org)
    .bind(div2)
    .execute(&c.db)
    .await
    .unwrap();
    assert!(c.get("/admin/a-traiter", &c.staff).await.1.contains("Litiges (0)"));
    // Le lien d'en-tête n'est pas filtré et n'apparaît pas pour un non-staff.
    assert!(!c.get("/", &c.member).await.1.contains("À traiter ("));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn valider_le_score_soumis(db: PgPool) {
    let c = setup(db).await;
    let s = c.seed(c.org, "").await;
    let uri = format!("/admin/a-traiter/{}/valider", s.disputed);
    let (st, html) = c.post(&uri, &c.staff, "resolution=+++").await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("obligatoire"));
    assert_eq!(c.status(s.disputed).await, "disputed");
    assert_eq!(c.post(&uri, &c.staff, "resolution=score+correct").await, (StatusCode::SEE_OTHER, "/admin/a-traiter".into()));
    assert_eq!(c.status(s.disputed).await, "validated");
    let (resolved, text): (String, String) = sqlx::query_as("select status::text, resolution from disputes where match_id = $1")
        .bind(s.disputed)
        .fetch_one(&c.db)
        .await
        .unwrap();
    assert_eq!((resolved.as_str(), text.as_str()), ("resolved", "score correct"));
    // Plus de litige : le service refuse, message affiché.
    let (st, html) = c.post(&uri, &c.staff, "resolution=encore").await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("contesté"), "{html}");
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn saisir_le_bon_score(db: PgPool) {
    let c = setup(db).await;
    let s = c.seed(c.org, "").await;
    let uri = format!("/admin/a-traiter/{}/score", s.disputed);
    // Résolution obligatoire pour un litige.
    assert_eq!(c.post(&uri, &c.staff, GAMES_4_0).await.0, StatusCode::UNPROCESSABLE_ENTITY);
    // Score invalide (3 manches) : refus du service, valeurs resaisies conservées.
    let (st, html) = c.post(&uri, &c.staff, &format!("{}&resolution=x", GAMES_4_0.replace("&winner_4=B", "&winner_4="))).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains(r#"role="alert""#));
    // Carte inconnue.
    assert_eq!(
        c.post(&uri, &c.staff, "mode_1=SZ&stage_1=nope&winner_1=A&resolution=x").await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(c.status(s.disputed).await, "disputed");
    assert_eq!(c.post(&uri, &c.staff, &format!("{GAMES_4_0}&resolution=erreur+de+saisie")).await.0, StatusCode::SEE_OTHER);
    assert_eq!(c.status(s.disputed).await, "validated");
    let winners: Vec<String> = sqlx::query_scalar("select winner from games where match_id = $1 order by number")
        .bind(s.disputed)
        .fetch_all(&c.db)
        .await
        .unwrap();
    assert_eq!(winners, ["B", "B", "B", "B"]);
    assert_eq!(c.count_open_disputes().await, 0);
}

impl Ctx {
    async fn count_open_disputes(&self) -> i64 {
        sqlx::query_scalar("select count(*) from disputes where status = 'open'").fetch_one(&self.db).await.unwrap()
    }
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn forfait_decision_du_staff_et_correction(db: PgPool) {
    let c = setup(db).await;
    let s = c.seed(c.org, "").await;
    // Décision du staff : forfait d'une équipe (résolution facultative).
    let uri = format!("/admin/a-traiter/{}/forfait", s.decision);
    assert_eq!(c.post(&uri, &c.staff, "loser=").await.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(c.post(&uri, &c.staff, "loser=B").await.0, StatusCode::SEE_OTHER);
    assert_eq!(c.status(s.decision).await, "forfeit");
    // Correction d'un match validé, depuis la page du match.
    let page = c.get(&format!("/matchs/{}", s.validated), &c.staff).await.1;
    assert!(page.contains(&format!("/admin/a-traiter/{}", s.validated)) && page.contains("Corriger le résultat"));
    assert!(!c.get(&format!("/matchs/{}", s.validated), &c.member).await.1.contains("Corriger le résultat"));
    let (st, form) = c.get(&format!("/admin/a-traiter/{}", s.validated), &c.staff).await;
    assert_eq!(st, StatusCode::OK);
    assert!(form.contains("Corriger le résultat"));
    assert_eq!(c.post(&format!("/admin/a-traiter/{}/forfait", s.validated), &c.staff, "loser=A").await.0, StatusCode::SEE_OTHER);
    assert_eq!(c.status(s.validated).await, "forfeit");
    assert_eq!(c.post(&format!("/admin/a-traiter/{}/score", s.validated), &c.staff, GAMES_4_0).await.0, StatusCode::SEE_OTHER);
    assert_eq!(c.status(s.validated).await, "validated");
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn cloisonnement_par_organisation(db: PgPool) {
    let c = setup(db).await;
    let other = new_org(&c.db, "guild2").await;
    let foreign = c.seed(other, "-x").await;
    for (uri, form) in [
        (format!("/admin/a-traiter/{}", foreign.disputed), ""),
        (format!("/admin/a-traiter/{}/valider", foreign.disputed), "resolution=ok"),
        (format!("/admin/a-traiter/{}/score", foreign.disputed), &format!("{GAMES_4_0}&resolution=ok")),
        (format!("/admin/a-traiter/{}/forfait", foreign.disputed), "loser=A&resolution=ok"),
        (format!("/admin/a-traiter/{}/forfait", foreign.decision), "loser=A"),
        (format!("/admin/a-traiter/{}/parties", foreign.decision), ""),
        (format!("/admin/a-traiter/{}/parties", foreign.decision), "battle=x"),
    ] {
        let (st, _) = if form.is_empty() { c.get(&uri, &c.staff).await } else { c.post(&uri, &c.staff, form).await };
        assert_eq!(st, StatusCode::NOT_FOUND, "{uri}");
    }
    assert_eq!(
        (c.status(foreign.disputed).await.as_str(), c.status(foreign.decision).await.as_str()),
        ("disputed", "staff_decision")
    );
    // La file de l'organisation courante ne montre rien d'une autre.
    let html = c.get("/admin/a-traiter?division=toutes", &c.staff).await.1;
    assert!(html.contains("Litiges (0)") && !html.contains("-x"));
    let _ = foreign.division;
}

/// Demi-finales T1-T4 (position 0, validée) et T2-T3 (position 1, en décision du staff), une semaine de playoffs.
async fn playoff_seed(c: &Ctx) -> (Uuid, Uuid, Uuid) {
    let s = c.seed(c.org, "").await;
    let (week, div): (Uuid, Uuid) = sqlx::query_as("select id, division_id from weeks limit 1").fetch_one(&c.db).await.unwrap();
    for (i, d) in [(2, "11"), (3, "18")] {
        sqlx::query("insert into weeks (organization_id, division_id, index, starts_at, ends_at, kind) values ($1, $2, $3, $4::timestamptz, $4::timestamptz + interval '6 days', 'playoff')")
            .bind(c.org).bind(div).bind(i).bind(format!("2027-01-{d}T00:00:00Z")).execute(&c.db).await.unwrap();
    }
    sqlx::query("update matches set kind = 'playoff', playoff_round = 1, playoff_position = 0 where id = $1")
        .bind(s.validated)
        .execute(&c.db)
        .await
        .unwrap();
    sqlx::query("update divisions set playoff_teams = 4, playoff_format = 'single' where id = $1")
        .bind(div)
        .execute(&c.db)
        .await
        .unwrap();
    // Autre paire d'équipes pour la deuxième demi-finale.
    let season: Uuid =
        sqlx::query_scalar("select season_id from divisions where id = $1").bind(div).fetch_one(&c.db).await.unwrap();
    let mut other = vec![];
    for n in ["Charlie", "Delta"] {
        let t: Uuid = sqlx::query_scalar("insert into teams (organization_id, name) values ($1, $2) returning id")
            .bind(c.org)
            .bind(n)
            .fetch_one(&c.db)
            .await
            .unwrap();
        other.push(sqlx::query_scalar::<_, Uuid>("insert into season_teams (organization_id, season_id, team_id, division_id) values ($1, $2, $3, $4) returning id")
            .bind(c.org).bind(season).bind(t).bind(div).fetch_one(&c.db).await.unwrap());
    }
    sqlx::query("update matches set team_a_id = $2, team_b_id = $3 where id = $1")
        .bind(s.decision)
        .bind(other[0])
        .bind(other[1])
        .execute(&c.db)
        .await
        .unwrap();
    sqlx::query("update matches set kind = 'playoff', playoff_round = 1, playoff_position = 1 where id = $1")
        .bind(s.decision)
        .execute(&c.db)
        .await
        .unwrap();
    let _ = week;
    (s.validated, s.decision, s.disputed)
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn playoffs_le_tour_suivant_est_cree_apres_la_decision(db: PgPool) {
    let c = setup(db).await;
    let (_, decision, _) = playoff_seed(&c).await;
    let n = || async {
        sqlx::query_scalar::<_, i64>("select count(*) from matches where kind = 'playoff'").fetch_one(&c.db).await.unwrap()
    };
    assert_eq!(n().await, 2);
    assert_eq!(c.post(&format!("/admin/a-traiter/{decision}/forfait"), &c.staff, "loser=B").await.0, StatusCode::SEE_OTHER);
    assert_eq!(n().await, 3, "finale créée");
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn playoffs_correction_refusee_si_le_tour_suivant_existe(db: PgPool) {
    let c = setup(db).await;
    let (semi, decision, _) = playoff_seed(&c).await;
    assert_eq!(c.post(&format!("/admin/a-traiter/{decision}/forfait"), &c.staff, "loser=B").await.0, StatusCode::SEE_OTHER);
    // La demi validée 4-0 pour A : donner la victoire à B est refusé (422), conserver A est accepté.
    let (st, html) = c.post(&format!("/admin/a-traiter/{semi}/score"), &c.staff, GAMES_4_0).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("tour suivant"), "{html}");
    assert_eq!(c.post(&format!("/admin/a-traiter/{semi}/forfait"), &c.staff, "loser=B").await.0, StatusCode::SEE_OTHER);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn report_en_rattrapage_decide_par_le_staff(db: PgPool) {
    let c = setup(db).await;
    let s = c.seed(c.org, "").await;
    let uri = format!("/admin/a-traiter/{}/reporter", s.decision);
    assert_eq!(c.post(&uri, &c.member, "").await.0, StatusCode::FORBIDDEN);
    assert_eq!(c.post(&uri, "", "").await.0, StatusCode::SEE_OTHER);
    assert!(c.get("/admin/a-traiter", &c.staff).await.1.contains(&uri));

    let (st, html) = c.post(&uri, &c.staff, "").await;
    assert!(st == StatusCode::UNPROCESSABLE_ENTITY && html.contains("crée-la avant de reporter ce match"), "{html}");
    assert_eq!(c.status(s.decision).await, "staff_decision");

    sqlx::query(
        "insert into weeks (organization_id, division_id, index, starts_at, ends_at, kind)
         values ($1, $2, 5, '2027-02-01T00:00:00Z', '2027-02-07T23:59:59Z', 'catchup')",
    )
    .bind(c.org)
    .bind(s.division)
    .execute(&c.db)
    .await
    .unwrap();
    assert_eq!(c.post(&uri, &c.staff, "").await, (StatusCode::SEE_OTHER, "/admin/a-traiter".into()));
    assert_eq!(c.status(s.decision).await, "unscheduled");
    let kind: String = sqlx::query_scalar("select w.kind::text from matches m join weeks w on w.id = m.week_id where m.id = $1")
        .bind(s.decision)
        .fetch_one(&c.db)
        .await
        .unwrap();
    assert_eq!(kind, "catchup");
    let n: i64 = sqlx::query_scalar("select count(*) from postponements").fetch_one(&c.db).await.unwrap();
    assert_eq!(n, 0, "E13 : aucune ligne postponements");

    let (st, html) = c.post(&uri, &c.staff, "").await;
    assert!(st == StatusCode::UNPROCESSABLE_ENTITY && html.contains("Le match est déjà en semaine de rattrapage."), "{html}");
    let (st, html) = c.post(&format!("/admin/a-traiter/{}/reporter", s.validated), &c.staff, "").await;
    assert!(st == StatusCode::UNPROCESSABLE_ENTITY && html.contains("Seul un match en décision du staff"), "{html}");
    assert_eq!(
        c.post(&format!("/admin/a-traiter/{}/reporter", uuid::Uuid::new_v4()), &c.staff, "").await.0,
        StatusCode::NOT_FOUND
    );
}

impl Ctx {
    /// Partie importée conservée pour `m`, jouée à 20:0`minute`, gagnée par la première équipe.
    async fn imported_battle(&self, m: Uuid, id: &str, minute: i64) {
        let players = |p: &str| {
            (1..=4)
                .map(|i| splat_core::import::ImportedPlayer { npln_id: format!("n-{p}{i}"), name: format!("{p}{i}#0") })
                .collect()
        };
        let played_at: jiff::Timestamp =
            "2027-01-06T20:00:00Z".parse::<jiff::Timestamp>().unwrap() + jiff::SignedDuration::from_mins(minute);
        let battle = splat_core::import::ImportedBattle {
            id: id.into(),
            played_at,
            mode: splat_core::Mode::SZ,
            stage: "scorch-gorge".into(),
            teams: [players("a"), players("b")],
            winner: 0,
        };
        sqlx::query(
            "insert into imported_battles (organization_id, match_id, battle_id, played_at, battle, raw)
             select organization_id, id, $2, $3::timestamptz, $4, '{}' from matches where id = $1",
        )
        .bind(m)
        .bind(id)
        .bind(played_at.to_string())
        .bind(serde_json::to_value(&battle).unwrap())
        .execute(&self.db)
        .await
        .unwrap();
    }
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn selection_manuelle_des_parties_importees(db: PgPool) {
    let c = setup(db).await;
    let s = c.seed(c.org, "").await;
    sqlx::query("insert into week_games (organization_id, week_id, number, mode) select organization_id, week_id, n, 'SZ' from matches, generate_series(1, 7) n where id = $1")
        .bind(s.decision)
        .execute(&c.db)
        .await
        .unwrap();
    for (i, minute) in [0, 10, 20, 30, 40].into_iter().enumerate() {
        c.imported_battle(s.decision, &format!("bt-{i}"), minute).await;
    }
    c.imported_battle(s.disputed, "bt-autre", 50).await;
    let uri = format!("/admin/a-traiter/{}/parties", s.decision);
    let four = "battle=bt-0&battle=bt-1&battle=bt-2&battle=bt-3";

    // Accès refusé à un non-staff, anonyme redirigé ; aucun effet.
    assert_eq!(c.get(&uri, &c.member).await.0, StatusCode::FORBIDDEN);
    assert_eq!(c.get(&uri, "").await.0, StatusCode::SEE_OTHER);
    assert_eq!(c.post(&uri, &c.member, four).await.0, StatusCode::FORBIDDEN);
    assert_eq!(c.post(&uri, "", four).await.0, StatusCode::SEE_OTHER);

    // Liens depuis la file, la page staff du match et la page publique (staff seulement).
    assert!(c.get("/admin/a-traiter", &c.staff).await.1.contains(&uri));
    assert!(c.get(&format!("/admin/a-traiter/{}", s.decision), &c.staff).await.1.contains(&uri));
    assert!(c.get(&format!("/matchs/{}", s.decision), &c.staff).await.1.contains(&uri));
    assert!(!c.get(&format!("/matchs/{}", s.decision), &c.member).await.1.contains(&uri));

    let (st, html) = c.get(&uri, &c.staff).await;
    assert_eq!(st, StatusCode::OK);
    assert!(html.contains("bt-3") && html.contains("Canyon aux colonnes") && html.contains("a1#0, a2#0"), "{html}");
    assert!(!html.contains("bt-autre"), "partie d'un autre match listée");

    // Partie d'un autre match refusée (pas d'IDOR), sélection vide refusée.
    let (st, html) = c.post(&uri, &c.staff, &format!("{four}&battle=bt-autre")).await;
    assert!(st == StatusCode::UNPROCESSABLE_ENTITY && html.contains("Sélection refusée"), "{html}");
    assert_eq!(c.post(&uri, &c.staff, "").await.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(c.status(s.decision).await, "staff_decision");
    let foreign = format!("/admin/a-traiter/{}/parties", Uuid::new_v4());
    assert_eq!(c.post(&foreign, &c.staff, four).await.0, StatusCode::NOT_FOUND);

    // Doublons refusés : la même partie quatre fois ne valide pas le match.
    let (st, html) = c.post(&uri, &c.staff, "battle=bt-0&battle=bt-0&battle=bt-0&battle=bt-0").await;
    assert!(st == StatusCode::UNPROCESSABLE_ENTITY && html.contains("plusieurs fois"), "{html}");
    // Partie choisie après la manche décisive : refusée, pas ignorée.
    let (st, html) = c.post(&uri, &c.staff, &format!("{four}&battle=bt-4")).await;
    assert!(st == StatusCode::UNPROCESSABLE_ENTITY && html.contains("en trop"), "{html}");
    assert_eq!(c.status(s.decision).await, "staff_decision");
    assert_eq!(c.associated(s.decision).await, 0);

    // Sélection incomplète sur un match non décidé : enregistrée, page en 422, cases conservées.
    let (st, html) = c.post(&uri, &c.staff, "battle=bt-0&battle=bt-2").await;
    assert!(st == StatusCode::UNPROCESSABLE_ENTITY && html.contains("Sélection enregistrée"), "{html}");
    assert!(html.contains(r#"value="bt-0" checked"#) && html.contains(r#"value="bt-2" checked"#), "{html}");
    assert!(!html.contains(r#"value="bt-1" checked"#), "{html}");
    assert_eq!(c.associated(s.decision).await, 2);

    // Sélection valide : 4 manches écrites ; joueurs hors roster → litige « joueur non inscrit ».
    assert_eq!(c.post(&uri, &c.staff, four).await, (StatusCode::SEE_OTHER, "/admin/a-traiter".into()));
    let games: i64 = sqlx::query_scalar("select count(*) from games where match_id = $1 and winner = 'A'")
        .bind(s.decision)
        .fetch_one(&c.db)
        .await
        .unwrap();
    assert_eq!(games, 4);
    assert_eq!(c.status(s.decision).await, "disputed");

    // Match décidé : une sélection incomplète est refusée et ne modifie rien (manches et parties associées).
    let (st, html) = c.post(&uri, &c.staff, "battle=bt-0&battle=bt-1").await;
    assert!(st == StatusCode::UNPROCESSABLE_ENTITY && html.contains("déjà décidé"), "{html}");
    let games: i64 =
        sqlx::query_scalar("select count(*) from games where match_id = $1").bind(s.decision).fetch_one(&c.db).await.unwrap();
    assert_eq!((games, c.associated(s.decision).await), (4, 4));
    assert_eq!(c.status(s.decision).await, "disputed");
}

impl Ctx {
    /// Parties importées de `m` associées à une manche.
    async fn associated(&self, m: Uuid) -> i64 {
        sqlx::query_scalar("select count(*) from imported_battles where match_id = $1 and game_number is not null")
            .bind(m)
            .fetch_one(&self.db)
            .await
            .unwrap()
    }
}

/// « C'était moi » : demande du joueur, décision du staff, saison sur la page joueur, annulation.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn rattachement_d_un_ancien_joueur(db: PgPool) {
    let c = setup(db).await;
    c.seed(c.org, "").await;
    let (team, st): (Uuid, Uuid) =
        sqlx::query_as("select t.id, st.id from season_teams st join teams t on t.id = st.team_id where t.name = 'Alpha'")
            .fetch_one(&c.db)
            .await
            .unwrap();
    for (id, name) in [(1, "Àlice !"), (2, "Zed"), (3, "p3"), (4, "p4"), (5, "p5"), (6, "p6"), (7, "p7")] {
        sqlx::query(
            "insert into legacy_roster (organization_id, season_team_id, legacy_player_id, name) values ($1, $2, $3, $4)",
        )
        .bind(c.org)
        .bind(st)
        .bind(id)
        .bind(name)
        .execute(&c.db)
        .await
        .unwrap();
    }
    sqlx::query("update users set discord_username = 'àlice'").execute(&c.db).await.unwrap();
    let bob: Uuid = sqlx::query_scalar("insert into users (discord_id, discord_username) values ('d2', 'bob') returning id")
        .fetch_one(&c.db)
        .await
        .unwrap();
    let s = SessionData { user_id: bob, roles: Roles { admin: false, staff: false }, roles_checked_at: 0 };
    let bob_cookie = format!("__session={}", sign(&["test-secret".to_string()], &s));
    let alice: Uuid = sqlx::query_scalar("select id from users where discord_id = 'd1'").fetch_one(&c.db).await.unwrap();
    let (team_url, claim_url, profile) = (format!("/equipes/{team}"), "/moi/anciens-joueurs/1", format!("/joueurs/{alice}"));

    // Suggestion au pseudo identique (casse et ponctuation ignorées) ; anonyme renvoyé vers la connexion.
    let (_, html) = c.get("/moi", &c.member).await;
    assert!(html.contains("Àlice !") && !html.contains("Zed"), "{html}");
    assert!(!c.get("/moi", &bob_cookie).await.1.contains("Mes anciennes saisons"));
    let (code, to) = c.post(claim_url, "", "").await;
    assert_eq!((code, to.as_str()), (StatusCode::SEE_OTHER, "/auth/discord?returnTo=%2Fmoi"));

    // Demande : aucun effet public avant la décision ; une seconde demande identique ne change rien.
    for _ in 0..2 {
        let (code, to) = c.post(claim_url, &c.member, &format!("returnTo={team_url}")).await;
        assert_eq!((code, &to), (StatusCode::SEE_OTHER, &team_url));
    }
    assert_eq!(c.post(claim_url, &bob_cookie, "returnTo=//evil.test").await.1, "/moi");
    assert!(c.get(&team_url, &c.member).await.1.contains("Demande envoyée"));
    assert!(c.get(&profile, "").await.1.contains("Aucune équipe pour le moment."));
    assert_eq!(c.post("/moi/anciens-joueurs/999", &c.member, "").await.0, StatusCode::NOT_FOUND);

    let id = async |u: Uuid| -> Uuid {
        sqlx::query_scalar("select id from legacy_claims where user_id = $1 and legacy_player_id = 1")
            .bind(u)
            .fetch_one(&c.db)
            .await
            .unwrap()
    };
    let act = |id: Uuid, a: &str| format!("/admin/a-traiter/anciens-joueurs/{id}/{a}");
    let (mine, his) = (id(alice).await, id(bob).await);
    assert!(c.get("/admin/a-traiter", &c.staff).await.1.contains("Anciens joueurs (2)"));
    assert_eq!(c.post(&act(mine, "valider"), &c.member, "").await.0, StatusCode::FORBIDDEN);
    assert_eq!(c.post(&act(mine, "autre"), &c.staff, "").await.0, StatusCode::NOT_FOUND);

    // Validée : la saison apparaît sur la page joueur, sans créer d'entrée de roster (ni droit de capitaine).
    assert_eq!(c.post(&act(mine, "valider"), &c.staff, "").await.0, StatusCode::SEE_OTHER);
    assert_eq!(c.post(&act(mine, "refuser"), &c.staff, "").await.0, StatusCode::NOT_FOUND, "déjà traitée");
    assert!(c.get(&profile, "").await.1.contains(&team_url));
    assert!(c.get(&team_url, "").await.1.contains(&profile));
    let entries: i64 = sqlx::query_scalar("select count(*) from roster_entries").fetch_one(&c.db).await.unwrap();
    assert_eq!(entries, 0);

    // Un ancien joueur, un seul compte.
    let (code, html) = c.post(&act(his, "valider"), &c.staff, "").await;
    assert!(code == StatusCode::UNPROCESSABLE_ENTITY && html.contains("déjà rattaché"), "{html}");

    // Annulation puis refus : plus rien sur la page joueur, l'autre demande peut être validée.
    c.post(&act(mine, "annuler"), &c.staff, "").await;
    assert!(!c.get(&profile, "").await.1.contains(&team_url));
    c.post(&act(mine, "refuser"), &c.staff, "").await;
    assert!(c.get(&team_url, &c.member).await.1.contains("Demande refusée"));
    assert_eq!(c.post(&act(his, "valider"), &c.staff, "").await.0, StatusCode::SEE_OTHER);

    // Cinq demandes en attente au plus par compte.
    for n in 2..=6 {
        assert_eq!(c.post(&format!("/moi/anciens-joueurs/{n}"), &c.member, "").await.0, StatusCode::SEE_OTHER);
    }
    let (code, html) = c.post("/moi/anciens-joueurs/7", &c.member, "").await;
    assert!(code == StatusCode::UNPROCESSABLE_ENTITY && html.contains("trop de demandes"), "{html}");

    // Demande d'une autre organisation : invisible pour ce staff.
    let other = new_org(&c.db, "guild2").await;
    sqlx::query("update legacy_claims set organization_id = $1, status = 'pending' where id = $2")
        .bind(other)
        .bind(his)
        .execute(&c.db)
        .await
        .unwrap();
    assert_eq!(c.post(&act(his, "valider"), &c.staff, "").await.0, StatusCode::NOT_FOUND);
}
