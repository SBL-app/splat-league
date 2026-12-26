//! Équipes côté joueur : rendu, parcours création → invitation → acceptation → capitaine → départ, 403, invitation expirée.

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
    org: Uuid,
    league: Uuid,
    users: Vec<Uuid>,
    cookies: Vec<String>,
}

const ALICE: usize = 0;
const BOB: usize = 1;
const CAROL: usize = 2;

/// Alice et Bob ont un pseudo en jeu, Carol non.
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
    let now = jiff::Timestamp::now().as_millisecond();
    let (mut users, mut cookies) = (vec![], vec![]);
    for (i, name) in ["alice", "bob", "carol"].into_iter().enumerate() {
        let id: Uuid = sqlx::query_scalar("insert into users (discord_id, discord_username) values ($1, $2) returning id")
            .bind(format!("d{i}"))
            .bind(name)
            .fetch_one(&db)
            .await
            .unwrap();
        if i < CAROL {
            sqlx::query("insert into in_game_names (user_id, name, valid_from) values ($1, $2, '2020-01-01T00:00:00Z')")
                .bind(id)
                .bind(format!("{name}#000{i}"))
                .execute(&db)
                .await
                .unwrap();
        }
        let s = SessionData { user_id: id, roles: Roles::default(), roles_checked_at: now };
        cookies.push(format!("__session={}", sign(&["test-secret".to_string()], &s)));
        users.push(id);
    }
    let app = router(AppState::new(db.clone(), Config::parse(&env).unwrap()));
    Ctx { app, db, org, league, users, cookies }
}

async fn read(res: Response<Body>) -> (StatusCode, String) {
    let status = res.status();
    if status.is_redirection() {
        return (status, res.headers()["location"].to_str().unwrap().to_string());
    }
    (status, String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap())
}

impl Ctx {
    async fn get(&self, uri: &str, who: Option<usize>) -> (StatusCode, String) {
        let cookie = who.map_or("", |i| &self.cookies[i]);
        let req = Request::get(uri).header("cookie", cookie).body(Body::empty()).unwrap();
        read(self.app.clone().oneshot(req).await.unwrap()).await
    }

    async fn post(&self, uri: &str, who: Option<usize>, form: &str) -> (StatusCode, String) {
        let cookie = who.map_or("", |i| &self.cookies[i]);
        let req = Request::post(uri)
            .header("cookie", cookie)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from(form.to_string()))
            .unwrap();
        read(self.app.clone().oneshot(req).await.unwrap()).await
    }

    async fn season(&self, name: &str, first_monday: &str, status: &str) -> Uuid {
        sqlx::query_scalar(
            "insert into seasons (organization_id, league_id, name, first_monday, status) values ($1, $2, $3, $4::date, $5::season_status) returning id",
        )
        .bind(self.org)
        .bind(self.league)
        .bind(name)
        .bind(first_monday)
        .bind(status)
        .fetch_one(&self.db)
        .await
        .unwrap()
    }

    /// Alice crée « Calmars » ; renvoie le chemin de la page de gestion.
    async fn create_team(&self, season: Uuid) -> String {
        let (st, loc) = self.post("/mon-equipe/nouvelle", Some(ALICE), &format!("season_id={season}&name=Calmars")).await;
        assert_eq!(st, StatusCode::SEE_OTHER, "{loc}");
        assert!(loc.starts_with("/mon-equipe/inscription/"), "{loc}");
        loc
    }

    /// Lien d'invitation créé par Alice : (chemin `/invitations/…`).
    async fn invite_path(&self, manage: &str) -> String {
        let (st, html) = self.post(&format!("{manage}/invitation"), Some(ALICE), "").await;
        assert_eq!(st, StatusCode::OK, "{html}");
        let start = html.find("http://localhost:3000/invitations/").expect("lien affiché");
        let url = &html[start..];
        url[..url.find('"').unwrap()].trim_start_matches("http://localhost:3000").to_string()
    }
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn parcours_creation_invitation_capitaine_depart(db: PgPool) {
    let c = setup(db).await;
    let season = c.season("Saison 1", "2099-01-05", "registration").await;

    let (st, html) = c.get("/mon-equipe/nouvelle", Some(ALICE)).await;
    assert!(st == StatusCode::OK && html.contains("Saison 1") && html.contains("Créer l'équipe"), "{html}");

    let manage = c.create_team(season).await;
    let (st, html) = c.get(&manage, Some(ALICE)).await;
    assert!(
        st == StatusCode::OK
            && html.contains("Calmars")
            && html.contains("alice#0000")
            && html.contains("Créer un lien d'invitation")
    );

    let invite = c.invite_path(&manage).await;
    let (st, html) = c.get(&invite, Some(BOB)).await;
    assert!(st == StatusCode::OK && html.contains("Calmars") && html.contains("Rejoindre"), "{html}");
    assert_eq!(c.post(&invite, Some(BOB), "").await, (StatusCode::SEE_OTHER, "/moi".into()));

    let (_, html) = c.get("/moi", Some(BOB)).await;
    assert!(html.contains("Mes équipes") && html.contains("Calmars"), "{html}");

    let form = format!("user_id={}&captain=true", c.users[BOB]);
    assert_eq!(c.post(&format!("{manage}/capitaine"), Some(ALICE), &form).await, (StatusCode::SEE_OTHER, manage.clone()));
    let (_, html) = c.get(&manage, Some(BOB)).await;
    assert!(html.contains("Retirer capitaine") && html.contains("Créer un lien d'invitation"), "Bob est capitaine : {html}");

    assert_eq!(c.post(&format!("{manage}/quitter"), Some(BOB), "").await, (StatusCode::SEE_OTHER, "/moi".into()));
    let (st, _) = c.get(&manage, Some(BOB)).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "Bob n'est plus membre");
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn non_capitaine_sans_boutons_et_403_sur_les_actions(db: PgPool) {
    let c = setup(db).await;
    let season = c.season("Saison 1", "2099-01-05", "registration").await;
    let manage = c.create_team(season).await;
    let invite = c.invite_path(&manage).await;
    c.post(&invite, Some(BOB), "").await;

    let (st, html) = c.get(&manage, Some(BOB)).await;
    assert_eq!(st, StatusCode::OK);
    for absent in ["Créer un lien d'invitation", "Nommer capitaine", "Retirer du roster"] {
        assert!(!html.contains(absent), "{absent} visible pour un non-capitaine");
    }
    assert!(html.contains("Quitter l'équipe"));

    let form = format!("user_id={}&captain=true", c.users[BOB]);
    for (path, body) in [("invitation", String::new()), ("capitaine", form), ("retirer", format!("user_id={}", c.users[ALICE]))] {
        let (st, _) = c.post(&format!("{manage}/{path}"), Some(BOB), &body).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{path}");
    }
    // Ni membre ni capitaine : pas de lecture non plus.
    assert_eq!(c.get(&manage, Some(CAROL)).await.0, StatusCode::FORBIDDEN);
    // Sans session : connexion.
    let (st, loc) = c.post(&format!("{manage}/invitation"), None, "").await;
    assert!(st == StatusCode::SEE_OTHER && loc.starts_with("/auth/discord?"), "{loc}");
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn invitation_expiree_inconnue_ou_sans_pseudo(db: PgPool) {
    let c = setup(db).await;
    let season = c.season("Saison 1", "2099-01-05", "registration").await;
    let manage = c.create_team(season).await;
    let invite = c.invite_path(&manage).await;

    // Sans pseudo en jeu : renvoi vers /moi avec retour à l'invitation, pas de bouton, refus du POST.
    let (st, html) = c.get(&invite, Some(CAROL)).await;
    assert!(st == StatusCode::OK && html.contains(&format!("/moi?returnTo={invite}")) && !html.contains(">Rejoindre<"), "{html}");
    let (st, html) = c.post(&invite, Some(CAROL), "").await;
    assert!(st == StatusCode::UNPROCESSABLE_ENTITY && html.contains("pseudo en jeu manquant"), "{html}");

    // Sans session : connexion puis retour à l'invitation.
    let (st, loc) = c.get(&invite, None).await;
    assert!(st == StatusCode::SEE_OTHER && loc.contains("returnTo=%2Finvitations%2F"), "{loc}");

    let (st, html) = c.get("/invitations/inconnu", Some(BOB)).await;
    assert!(st == StatusCode::NOT_FOUND && html.contains("existe pas"), "{html}");

    sqlx::query("update team_invites set expires_at = now() - interval '1 hour'").execute(&c.db).await.unwrap();
    let (st, html) = c.get(&invite, Some(BOB)).await;
    assert!(st == StatusCode::GONE && html.contains("expiré") && !html.contains(">Rejoindre<"), "{html}");
    let (st, html) = c.post(&invite, Some(BOB), "").await;
    assert!(st == StatusCode::GONE && html.contains("expiré"), "{html}");
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn creation_sans_pseudo_et_nom_invalide(db: PgPool) {
    let c = setup(db).await;
    let season = c.season("Saison 1", "2099-01-05", "registration").await;
    let (_, html) = c.get("/mon-equipe/nouvelle", Some(CAROL)).await;
    assert!(html.contains("/moi?returnTo=/mon-equipe/nouvelle"), "{html}");
    let (st, html) = c.post("/mon-equipe/nouvelle", Some(CAROL), &format!("season_id={season}&name=Calmars")).await;
    assert!(st == StatusCode::UNPROCESSABLE_ENTITY && html.contains("pseudo en jeu manquant"), "{html}");
    let (st, html) = c.post("/mon-equipe/nouvelle", Some(ALICE), &format!("season_id={season}&name=a")).await;
    assert!(st == StatusCode::UNPROCESSABLE_ENTITY && html.contains("2 à 32"), "{html}");
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn reinscription_affiche_les_joueurs_non_repris(db: PgPool) {
    let c = setup(db).await;
    let old = c.season("Saison 1", "2099-01-05", "registration").await;
    let manage = c.create_team(old).await;
    let invite = c.invite_path(&manage).await;
    c.post(&invite, Some(BOB), "").await;
    sqlx::query("update seasons set status = 'finished' where id = $1").bind(old).execute(&c.db).await.unwrap();
    let new = c.season("Saison 2", "2099-06-08", "registration").await;
    sqlx::query("delete from in_game_names where user_id = $1").bind(c.users[BOB]).execute(&c.db).await.unwrap();

    let (_, html) = c.get("/moi", Some(ALICE)).await;
    let start = html.find("/mon-equipe/reinscription/").expect("bouton Réinscrire");
    let path = html[start..html[start..].find('"').unwrap() + start].to_string();
    assert!(html.contains("Réinscrire"));

    let (st, html) = c.get(&path, Some(ALICE)).await;
    assert!(st == StatusCode::OK && html.contains("Reprendre le roster précédent") && html.contains("Saison 2"), "{html}");
    // Un non-capitaine n'a pas la page.
    assert_eq!(c.get(&path, Some(BOB)).await.0, StatusCode::FORBIDDEN);
    assert_eq!(c.post(&path, Some(BOB), &format!("season_id={new}")).await.0, StatusCode::FORBIDDEN);

    let (st, html) = c.post(&path, Some(ALICE), &format!("season_id={new}&copy_previous=on")).await;
    assert!(st == StatusCode::OK && html.contains("bob") && html.contains("pas de pseudo en jeu déclaré"), "{html}");

    // Déjà inscrite : message, pas de 500.
    let (st, html) = c.post(&path, Some(ALICE), &format!("season_id={new}")).await;
    assert!(st == StatusCode::UNPROCESSABLE_ENTITY && html.contains("déjà inscrite"), "{st} {html}");
}

/// Pré-saison en cours (commencée il y a une semaine, 4 semaines), « Calmars » (Alice) et « Poulpes » (Bob) à 4 joueurs.
async fn free_match_setup(c: &Ctx) -> [String; 2] {
    let season = c.season("Saison 1", "2099-01-05", "registration").await;
    let container: Uuid = sqlx::query_scalar(
        "insert into divisions (organization_id, season_id, kind, rank, name) values ($1, $2, 'preseason', 0, 'Pré-saison') returning id",
    )
    .bind(c.org)
    .bind(season)
    .fetch_one(&c.db)
    .await
    .unwrap();
    sqlx::query(
        "insert into weeks (organization_id, division_id, index, starts_at, ends_at, kind)
         select $1, $2, i, now() + (i - 2) * interval '7 days', now() + (i - 1) * interval '7 days' - interval '1 second', 'preseason'
         from generate_series(1, 4) i",
    )
    .bind(c.org)
    .bind(container)
    .execute(&c.db)
    .await
    .unwrap();
    let mut out = [String::new(), String::new()];
    for (i, name) in ["Calmars", "Poulpes"].into_iter().enumerate() {
        let team: Uuid = sqlx::query_scalar("insert into teams (organization_id, name) values ($1, $2) returning id")
            .bind(c.org)
            .bind(name)
            .fetch_one(&c.db)
            .await
            .unwrap();
        // Seeding fourni : il ne doit jamais apparaître côté joueur.
        let st: Uuid = sqlx::query_scalar(
            "insert into season_teams (organization_id, season_id, team_id, preseason_seed) values ($1, $2, $3, $4) returning id",
        )
        .bind(c.org)
        .bind(season)
        .bind(team)
        .bind(i as i32 + 1)
        .fetch_one(&c.db)
        .await
        .unwrap();
        for k in 0..4 {
            let user: Uuid = if k == 0 {
                c.users[i]
            } else {
                sqlx::query_scalar("insert into users (discord_id, discord_username) values ($1, $1) returning id")
                    .bind(format!("{name}{k}"))
                    .fetch_one(&c.db)
                    .await
                    .unwrap()
            };
            sqlx::query("insert into roster_entries (organization_id, season_id, season_team_id, user_id, is_captain) values ($1, $2, $3, $4, $5)")
                .bind(c.org).bind(season).bind(st).bind(user).bind(k == 0).execute(&c.db).await.unwrap();
        }
        out[i] = format!("/mon-equipe/inscription/{st}");
    }
    out
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn defi_envoye_accepte_refuse_annule(db: PgPool) {
    let c = setup(db).await;
    let [calmars, poulpes] = free_match_setup(&c).await;
    let poulpes_id = poulpes.rsplit('/').next().unwrap();
    let anchor = |p: &str| (StatusCode::SEE_OTHER, format!("{p}#matchs-libres"));
    let challenge = || async {
        assert_eq!(c.post(&format!("{calmars}/defis"), Some(ALICE), &format!("opponent={poulpes_id}")).await, anchor(&calmars));
        let id: Uuid =
            sqlx::query_scalar("select id from preseason_challenges where status = 'pending'").fetch_one(&c.db).await.unwrap();
        id
    };

    let (st, html) = c.get(&calmars, Some(ALICE)).await;
    assert!(st == StatusCode::OK && html.contains("Envoyer le défi") && html.contains(">Poulpes</option>"), "{html}");
    assert!(html.contains("pas encore définies"), "cartes non définies : message, sans blocage");
    for secret in ["Elo", "seed", "brouillon", "provisoire", "intention"] {
        assert!(!html.contains(secret), "{secret} visible côté joueur");
    }

    let id = challenge().await;
    let (st, html) = c.post(&format!("{calmars}/defis"), Some(ALICE), &format!("opponent={poulpes_id}")).await;
    assert!(st == StatusCode::UNPROCESSABLE_ENTITY && html.contains("déjà en attente"), "{html}");
    let (_, html) = c.get("/moi", Some(BOB)).await;
    assert!(html.contains("Calmars défie ton équipe"), "{html}");
    // Le demandeur n'accepte pas son propre défi ; un étranger ne voit rien.
    assert_eq!(c.post(&format!("{calmars}/defis/{id}/accepter"), Some(ALICE), "").await.0, StatusCode::FORBIDDEN);
    assert_eq!(c.post(&format!("{poulpes}/defis/{id}/accepter"), Some(CAROL), "").await.0, StatusCode::FORBIDDEN);
    assert_eq!(c.post(&format!("{poulpes}/defis/{id}/autre"), Some(BOB), "").await.0, StatusCode::NOT_FOUND);
    assert_eq!(c.post(&format!("{poulpes}/defis/{}/refuser", Uuid::new_v4()), Some(BOB), "").await.0, StatusCode::NOT_FOUND);
    assert_eq!(c.post(&format!("{calmars}/defis/{id}/annuler"), Some(ALICE), "").await, anchor(&calmars));

    let id = challenge().await;
    assert_eq!(c.post(&format!("{poulpes}/defis/{id}/refuser"), Some(BOB), "").await, anchor(&poulpes));

    // Redéfier après un refus : 24 h d'attente, avec l'heure de déblocage.
    let (st, html) = c.post(&format!("{calmars}/defis"), Some(ALICE), &format!("opponent={poulpes_id}")).await;
    assert!(st == StatusCode::UNPROCESSABLE_ENTITY && html.contains("à nouveau à partir du"), "{html}");
    sqlx::query("update preseason_challenges set decided_at = decided_at - interval '1 day'").execute(&c.db).await.unwrap();

    let id = challenge().await;
    // Le chemin doit désigner une des deux équipes du défi, même pour un capitaine légitime.
    let elsewhere = format!("/mon-equipe/inscription/{}/defis/{id}", Uuid::new_v4());
    for action in ["accepter", "refuser"] {
        assert_eq!(c.post(&format!("{elsewhere}/{action}"), Some(BOB), "").await.0, StatusCode::NOT_FOUND);
    }
    let (_, html) = c.get(&poulpes, Some(BOB)).await;
    assert!(html.contains(&format!("/defis/{id}/accepter")) && html.contains(&format!("/defis/{id}/refuser")), "{html}");
    let (st, page) = c.post(&format!("{poulpes}/defis/{id}/accepter"), Some(BOB), "").await;
    assert!(st == StatusCode::SEE_OTHER && page.starts_with("/matchs/"), "{page}");
    let (st, html) = c.post(&format!("{poulpes}/defis/{id}/accepter"), Some(BOB), "").await;
    assert!(st == StatusCode::UNPROCESSABLE_ENTITY && html.contains("plus en attente"), "{html}");
    // Page du match publique ; créneau possible au-delà de la semaine d'acceptation.
    assert_eq!(c.get(&page, None).await.0, StatusCode::OK);
    let (_, html) = c.get(&page, Some(BOB)).await;
    assert!(html.contains("Match libre, à jouer pendant la pré-saison"), "{html}");
    assert!(!html.contains("Demander un report"), "pas de report en pré-saison");
    let day = (jiff::Timestamp::now() + jiff::SignedDuration::from_hours(12 * 24)).to_string();
    let form = format!("starts_at={}T21:00", &day[..10]);
    assert_eq!(c.post(&format!("{page}/creneaux"), Some(BOB), &form).await, (StatusCode::SEE_OTHER, page.clone()));
    let (_, html) = c.get(&calmars, Some(ALICE)).await;
    assert!(html.contains(&page) && html.contains(">Poulpes</option>"), "revanche : {html}");
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn pas_de_defi_hors_pre_saison(db: PgPool) {
    let c = setup(db).await;
    let [calmars, poulpes] = free_match_setup(&c).await;
    sqlx::query("update weeks set starts_at = starts_at - interval '60 days', ends_at = ends_at - interval '60 days'")
        .execute(&c.db)
        .await
        .unwrap();
    let (_, html) = c.get(&calmars, Some(ALICE)).await;
    assert!(!html.contains("Matchs libres"), "{html}");
    let form = format!("opponent={}", poulpes.rsplit('/').next().unwrap());
    let (st, html) = c.post(&format!("{calmars}/defis"), Some(ALICE), &form).await;
    assert!(st == StatusCode::UNPROCESSABLE_ENTITY && html.contains("aucune pré-saison en cours"), "{html}");
}

/// Pré-saison de 4 semaines (minimum 2) commencée il y a trois semaines : inscriptions fermées depuis une semaine.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn inscription_exceptionnelle_apres_la_fermeture(db: PgPool) {
    let c = setup(db).await;
    let season = c.season("Saison 1", "2099-01-05", "registration").await;
    let configure = async |weeks_ago: i32| {
        sqlx::query(
            "update seasons set preseason_rounds = 4, preseason_first_monday = date_trunc('week', now())::date - 7 * $1::int",
        )
        .bind(weeks_ago)
        .execute(&c.db)
        .await
        .unwrap();
    };
    configure(0).await;
    assert!(c.get("/mon-equipe/nouvelle", Some(ALICE)).await.1.contains("Saison 1 (inscriptions jusqu"));
    let home = c.get("/", None).await.1;
    assert!(home.contains("Inscriptions ouvertes") && home.contains("Fermeture le lun."), "{home}");

    configure(3).await;
    assert!(c.get("/mon-equipe/nouvelle", Some(ALICE)).await.1.contains("Aucune saison n'est ouverte"));
    assert!(c.get("/", None).await.1.contains("Inscriptions closes"));
    let form = format!("season_id={season}&name=Calmars");
    assert_eq!(c.post("/mon-equipe/nouvelle", Some(ALICE), &form).await.0, StatusCode::UNPROCESSABLE_ENTITY);

    // Lien créé, affiché et annulé par un admin seulement.
    let s = SessionData {
        user_id: c.users[CAROL],
        roles: Roles { admin: true, staff: true },
        roles_checked_at: jiff::Timestamp::now().as_millisecond(),
    };
    let mut c = c;
    c.cookies.push(format!("__session={}", sign(&["test-secret".to_string()], &s)));
    let admin = Some(CAROL + 1);
    let page = format!("/admin/saisons/{season}");
    assert_eq!(c.post(&format!("{page}/liens"), Some(ALICE), "").await.0, StatusCode::FORBIDDEN);
    let link = async || {
        assert_eq!(c.post(&format!("{page}/liens"), admin, "").await, (StatusCode::SEE_OTHER, page.clone()));
        let html = c.get(&page, admin).await.1;
        let start = html.find("http://localhost:3000/inscriptions/").expect("lien affiché");
        let url = &html[start..];
        url[..url.find('"').unwrap()].trim_start_matches("http://localhost:3000").to_string()
    };
    let path = link().await;
    let id: Uuid = sqlx::query_scalar("select id from registration_links").fetch_one(&c.db).await.unwrap();
    assert_eq!(c.post(&format!("{page}/liens/{id}/annuler"), Some(ALICE), "").await.0, StatusCode::FORBIDDEN);
    assert_eq!(c.post(&format!("{page}/liens/{id}/annuler"), admin, "").await.0, StatusCode::SEE_OTHER);
    assert_eq!(c.get(&path, Some(ALICE)).await.0, StatusCode::NOT_FOUND);

    // Équipe à réinscrire proposée ; une erreur garde le lien, un succès le consomme.
    let path = link().await;
    let token = path.rsplit('/').next().unwrap();
    assert!(c.get(&path, None).await.1.starts_with("/auth/discord?returnTo="));
    let old = c.season("Saison 0", "2026-01-05", "finished").await;
    let team: Uuid = sqlx::query_scalar("insert into teams (organization_id, name) values ($1, 'Poulpes') returning id")
        .bind(c.org)
        .fetch_one(&c.db)
        .await
        .unwrap();
    sqlx::query(
        "with st as (insert into season_teams (organization_id, season_id, team_id) values ($1, $2, $3) returning id)
         insert into roster_entries (organization_id, season_id, season_team_id, user_id, is_captain) select $1, $2, id, $4, true from st",
    )
    .bind(c.org)
    .bind(old)
    .bind(team)
    .bind(c.users[ALICE])
    .execute(&c.db)
    .await
    .unwrap();
    let (st, html) = c.get(&path, Some(ALICE)).await;
    assert!(st == StatusCode::OK && html.contains("Réinscrire Poulpes") && html.contains("Créer une équipe"), "{html}");
    let (st, html) = c.post("/mon-equipe/nouvelle", Some(BOB), &format!("season_id={season}&name=X&link={token}")).await;
    assert!(st == StatusCode::UNPROCESSABLE_ENTITY && html.contains("2 à 32") && html.contains(token), "{html}");
    let reregister = format!("/mon-equipe/reinscription/{team}");
    let form = format!("season_id={season}&copy_previous=on&link={token}");
    let (st, to) = c.post(&reregister, Some(ALICE), &form).await;
    assert!(st == StatusCode::SEE_OTHER && to.starts_with("/mon-equipe/inscription/"), "{to}");
    assert_eq!(c.get(&path, Some(BOB)).await.0, StatusCode::NOT_FOUND);
    let (st, _) = c.post("/mon-equipe/nouvelle", Some(BOB), &format!("season_id={season}&name=Calmars&link={token}")).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let html = c.get(&page, admin).await.1;
    assert!(html.contains("Lien utilisé le") && !html.contains(token));
}

/// Engagée dans une saison en cours, une équipe ne se voit proposer que le tournoi, pas la saison suivante.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn inscription_ailleurs_pendant_une_saison(db: PgPool) {
    let c = setup(db).await;
    let s1 = c.season("Saison 1", "2027-01-04", "registration").await;
    c.post("/mon-equipe/nouvelle", Some(ALICE), &format!("season_id={s1}&name=Alpha")).await;
    sqlx::query("update seasons set status = 'running'").execute(&c.db).await.unwrap();
    c.season("Saison 2", "2027-06-07", "registration").await;
    let cup = c.season("Coupe", "2027-03-06", "registration").await;
    sqlx::query("update seasons set kind = 'tournament', starts_at = '2027-03-06T13:00:00Z' where id = $1")
        .bind(cup)
        .execute(&c.db)
        .await
        .unwrap();
    let team: Uuid = sqlx::query_scalar("select id from teams").fetch_one(&c.db).await.unwrap();
    let (st, html) = c.get(&format!("/mon-equipe/reinscription/{team}"), Some(ALICE)).await;
    assert!(st == StatusCode::OK && html.contains("Coupe (tournoi)") && !html.contains("Saison 2"), "{html}");
}
