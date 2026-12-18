//! Mouvements de joueurs en saison : demande (gestion d'équipe), réponse du joueur (`/moi`), validation staff
//! (`/admin/a-traiter`), messages des règles, 403.

use std::cell::Cell;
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
    org: Uuid,
    season: Uuid,
    /// Divisions de rang 1 à 3.
    divs: Vec<Uuid>,
    n: Cell<usize>,
}

struct Team {
    id: Uuid,
    /// `players[0]` est capitaine.
    players: Vec<Uuid>,
}

fn cookie(user: Uuid, staff: bool) -> String {
    let s = SessionData {
        user_id: user,
        roles: Roles { admin: false, staff },
        roles_checked_at: jiff::Timestamp::now().as_millisecond(),
    };
    format!("__session={}", sign(&["test-secret".to_string()], &s))
}

fn manage(t: &Team) -> String {
    format!("/mon-equipe/inscription/{}", t.id)
}

/// Saison en cours depuis 2020 (semaine 1 passée) : phase `in_season`.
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
    let league: Uuid = sqlx::query_scalar("insert into leagues (organization_id, name) values ($1, 'L') returning id")
        .bind(org)
        .fetch_one(&db)
        .await
        .unwrap();
    let season: Uuid = sqlx::query_scalar(
        "insert into seasons (organization_id, league_id, name, first_monday, status)
         values ($1, $2, 'S1', '2020-01-06', 'running') returning id",
    )
    .bind(org)
    .bind(league)
    .fetch_one(&db)
    .await
    .unwrap();
    let mut divs = vec![];
    for rank in 1..=3 {
        let d = sqlx::query_scalar(
            "insert into divisions (organization_id, season_id, rank, name) values ($1, $2, $3, $4) returning id",
        )
        .bind(org)
        .bind(season)
        .bind(rank)
        .bind(format!("D{rank}"))
        .fetch_one(&db)
        .await
        .unwrap();
        divs.push(d);
    }
    let app = router(AppState::new(db.clone(), Config::parse(&env).unwrap()));
    Ctx { app, db, org, season, divs, n: Cell::new(0) }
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

    /// Utilisateur `<name>` avec le pseudo en jeu `<name>#0001`.
    async fn user(&self, name: &str) -> Uuid {
        let i = self.n.get();
        self.n.set(i + 1);
        let id = sqlx::query_scalar("insert into users (discord_id, discord_username) values ($1, $2) returning id")
            .bind(format!("d{i}"))
            .bind(name)
            .fetch_one(&self.db)
            .await
            .unwrap();
        sqlx::query("insert into in_game_names (user_id, name, valid_from) values ($1, $2, '2019-01-01T00:00:00Z')")
            .bind(id)
            .bind(format!("{name}#0001"))
            .execute(&self.db)
            .await
            .unwrap();
        id
    }

    /// Équipe `name` en division de rang `rank`, avec `size` joueurs `<name>0`… (le premier capitaine).
    async fn team(&self, name: &str, rank: usize, size: usize) -> Team {
        let team: Uuid = sqlx::query_scalar("insert into teams (organization_id, name) values ($1, $2) returning id")
            .bind(self.org)
            .bind(name)
            .fetch_one(&self.db)
            .await
            .unwrap();
        let id: Uuid = sqlx::query_scalar(
            "insert into season_teams (organization_id, season_id, team_id, division_id) values ($1, $2, $3, $4) returning id",
        )
        .bind(self.org)
        .bind(self.season)
        .bind(team)
        .bind(self.divs[rank - 1])
        .fetch_one(&self.db)
        .await
        .unwrap();
        let mut players = vec![];
        for i in 0..size {
            let u = self.user(&format!("{}{i}", name.to_lowercase())).await;
            sqlx::query(
                "insert into roster_entries (organization_id, season_id, season_team_id, user_id, is_captain, joined_at)
                 values ($1, $2, $3, $4, $5, '2019-12-01T00:00:00Z')",
            )
            .bind(self.org)
            .bind(self.season)
            .bind(id)
            .bind(u)
            .bind(i == 0)
            .execute(&self.db)
            .await
            .unwrap();
            players.push(u);
        }
        Team { id, players }
    }

    /// Mouvement approuvé fictif vers `to` : consomme un quota du type `kind`.
    async fn used_quota(&self, to: Uuid, kind: &str) {
        let u = self.user(&format!("q{}", self.n.get())).await;
        sqlx::query(
            "insert into roster_moves (organization_id, season_id, kind, user_id, to_season_team_id, consumes_quota, status)
             values ($1, $2, $3::roster_move_kind, $4, $5, true, 'approved')",
        )
        .bind(self.org)
        .bind(self.season)
        .bind(kind)
        .bind(u)
        .bind(to)
        .execute(&self.db)
        .await
        .unwrap();
    }

    /// Dernier mouvement du joueur : (id, statut).
    async fn move_of(&self, user: Uuid) -> (Uuid, String) {
        sqlx::query_as("select id, status::text from roster_moves where user_id = $1 order by created_at desc limit 1")
            .bind(user)
            .fetch_one(&self.db)
            .await
            .unwrap()
    }

    async fn team_of(&self, user: Uuid) -> Option<Uuid> {
        sqlx::query_scalar("select season_team_id from roster_entries where user_id = $1 and left_at is null")
            .bind(user)
            .fetch_optional(&self.db)
            .await
            .unwrap()
    }

    /// Demande d'ajout par le capitaine (`players[0]`) de `t`.
    async fn ask(&self, t: &Team, user: Uuid) -> (StatusCode, String) {
        self.post(&format!("{}/mouvements/ajout", manage(t)), &cookie(t.players[0], false), &format!("user_id={user}")).await
    }
}

#[track_caller]
fn expect((st, html): (StatusCode, String), msg: &str) {
    assert!(st == StatusCode::UNPROCESSABLE_ENTITY && html.contains(msg), "{msg} : {st} {html}");
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn parcours_transfert_acceptation_validation(db: PgPool) {
    let c = setup(db).await;
    let a = c.team("Alpha", 1, 5).await;
    let b = c.team("Bravo", 1, 5).await;
    let staff = cookie(c.user("staff").await, true);
    let (cap_b, joueur) = (cookie(b.players[0], false), cookie(a.players[1], false));

    // Capitaine : quotas, recherche par pseudo en jeu, demande.
    let (st, html) = c.get(&format!("{}?q=ALPHA1%23", manage(&b)), &cap_b).await;
    assert!(st == StatusCode::OK && html.contains("Mouvements") && html.contains("2 ajout(s), 2 transfert(s)"), "{html}");
    assert!(html.contains("alpha1#0001 (alpha1)") && html.contains("Demander l'ajout"), "{html}");
    assert_eq!(c.ask(&b, a.players[1]).await, (StatusCode::SEE_OTHER, manage(&b)));
    let (_, html) = c.get(&manage(&b), &cap_b).await;
    assert!(html.contains("Transfert") && html.contains("en attente du joueur"), "{html}");

    // Joueur : demande visible sur /moi ; un autre ne peut pas répondre à sa place.
    let (id, _) = c.move_of(a.players[1]).await;
    let (_, html) = c.get("/moi", &joueur).await;
    assert!(html.contains("Demandes") && html.contains("Bravo (D1)") && html.contains("Accepter"), "{html}");
    let respond = format!("/moi/mouvements/{id}");
    assert_eq!(c.post(&respond, &cap_b, "accept=true").await.0, StatusCode::FORBIDDEN);
    assert_eq!(c.post(&respond, &joueur, "accept=true").await, (StatusCode::SEE_OTHER, "/moi".into()));
    assert_eq!(c.move_of(a.players[1]).await.1, "pending_staff");
    let (_, html) = c.get("/moi", &joueur).await;
    assert!(html.contains("Aucune demande en attente"), "{html}");
    let (st, html) = c.post(&respond, &joueur, "accept=true").await;
    assert!(st == StatusCode::UNPROCESSABLE_ENTITY && html.contains("attend pas la réponse du joueur"), "{html}");

    // Staff : file, 403 pour un non-staff, connexion pour un anonyme, validation.
    let (st, html) = c.get("/admin/a-traiter", &staff).await;
    assert!(
        st == StatusCode::OK && html.contains("Mouvements (1)") && html.contains("alpha1") && html.contains("Valider"),
        "{html}"
    );
    let valider = format!("/admin/a-traiter/mouvements/{id}/valider");
    assert_eq!(c.post(&valider, &cap_b, "").await.0, StatusCode::FORBIDDEN);
    assert_eq!(c.post(&format!("/admin/a-traiter/mouvements/{id}/refuser"), &cap_b, "").await.0, StatusCode::FORBIDDEN);
    assert_eq!(c.post(&valider, "", "").await.0, StatusCode::SEE_OTHER);
    assert_eq!(c.move_of(a.players[1]).await.1, "pending_staff");
    assert_eq!(c.post(&valider, &staff, "").await, (StatusCode::SEE_OTHER, "/admin/a-traiter".into()));
    assert_eq!(c.team_of(a.players[1]).await, Some(b.id));
    let (_, html) = c.get(&manage(&b), &cap_b).await;
    assert!(html.contains("validé") && html.contains("2 ajout(s), 1 transfert(s)"), "{html}");
    // Déjà traité : introuvable.
    assert_eq!(c.post(&valider, &staff, "").await.0, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn messages_des_regles(db: PgPool) {
    let c = setup(db).await;
    let full = c.team("Plein", 1, 8).await;
    let d1 = c.team("Haut", 1, 5).await;
    let d3 = c.team("Bas", 3, 5).await;
    let small = c.team("Petit", 2, 4).await;
    let free = c.user("libre").await;

    expect(c.ask(&full, free).await, "roster complet");
    expect(c.ask(&d3, d1.players[1]).await, "un joueur de D1 ne peut rejoindre qu&#39;une division ≤ D2");
    expect(c.ask(&d1, small.players[1]).await, "minimum de 4 joueurs");
    let leave = format!("{}/mouvements/depart", manage(&small));
    let me = small.players[1];
    expect(c.post(&leave, &cookie(me, false), &format!("user_id={me}")).await, "minimum de 4 joueurs");

    for _ in 0..2 {
        c.used_quota(d1.id, "add").await;
        c.used_quota(d1.id, "transfer").await;
    }
    expect(c.ask(&d1, free).await, "quota d&#39;ajouts atteint");
    expect(c.ask(&d1, d3.players[1]).await, "quota de transferts atteint");
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn membre_depart_et_refus_capitaine(db: PgPool) {
    let c = setup(db).await;
    let t = c.team("Alpha", 1, 5).await;
    let free = c.user("libre").await;
    let member = cookie(t.players[1], false);

    let (st, html) = c.get(&manage(&t), &member).await;
    assert!(st == StatusCode::OK && html.contains("Mouvements") && !html.contains("Ajouter un joueur"), "{html}");
    assert_eq!(html.matches("Demander un départ").count(), 1, "seulement sur sa ligne : {html}");
    let (st, _) = c.post(&format!("{}/mouvements/ajout", manage(&t)), &member, &format!("user_id={free}")).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    // Départ d'un autre joueur demandé par un non-capitaine : refusé.
    let leave = format!("{}/mouvements/depart", manage(&t));
    assert_eq!(c.post(&leave, &member, &format!("user_id={}", t.players[2])).await.0, StatusCode::FORBIDDEN);
    // Son propre départ : directement en attente du staff.
    let me = format!("user_id={}", t.players[1]);
    assert_eq!(c.post(&leave, &member, &me).await, (StatusCode::SEE_OTHER, manage(&t)));
    assert_eq!(c.move_of(t.players[1]).await.1, "pending_staff");
    expect(c.post(&leave, &member, &me).await, "déjà un mouvement en attente");
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn staff_refus_et_motif_du_service(db: PgPool) {
    let c = setup(db).await;
    let t = c.team("Alpha", 1, 7).await;
    let staff = cookie(c.user("staff").await, true);
    let (u1, u2, u3) = (c.user("un").await, c.user("deux").await, c.user("trois").await);
    for (u, accept) in [(u1, true), (u2, true), (u3, false)] {
        assert_eq!(c.ask(&t, u).await.0, StatusCode::SEE_OTHER);
        let (id, _) = c.move_of(u).await;
        let (st, _) = c.post(&format!("/moi/mouvements/{id}"), &cookie(u, false), &format!("accept={accept}")).await;
        assert_eq!(st, StatusCode::SEE_OTHER);
    }
    assert_eq!(c.move_of(u3).await.1, "rejected", "refus du joueur");
    let (m1, m2) = (c.move_of(u1).await.0, c.move_of(u2).await.0);
    assert_eq!(c.post(&format!("/admin/a-traiter/mouvements/{m1}/valider"), &staff, "").await.0, StatusCode::SEE_OTHER);
    // Roster complet depuis la demande : le motif du service s'affiche dans la file.
    expect(c.post(&format!("/admin/a-traiter/mouvements/{m2}/valider"), &staff, "").await, "roster complet");
    assert_eq!(c.post(&format!("/admin/a-traiter/mouvements/{m2}/refuser"), &staff, "").await.0, StatusCode::SEE_OTHER);
    assert_eq!(c.move_of(u2).await.1, "rejected");
    let unknown = format!("/admin/a-traiter/mouvements/{}/refuser", Uuid::nil());
    assert_eq!(c.post(&unknown, &staff, "").await.0, StatusCode::NOT_FOUND);
}
