//! Données réservées de la pré-saison (SPEC §16) : ni seeding, ni Elo, ni brouillon, ni intention sur aucune page
//! publique, de joueur, de capitaine ou de staff non admin. Aucune ne contient de classement de pré-saison.
#[path = "../../db/tests/common/mod.rs"]
mod common;

use std::collections::{BTreeSet, HashMap};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::Seed;
use http_body_util::BodyExt;
use jiff::{Timestamp, ToSpan};
use splat_db::preseason::{create_preseason, generate_week_draft, publish_week, swap_teams};
use splat_db::preseason_challenges::{accept_challenge, create_challenge};
use splat_db::second_seeding::seeding_comparison;
use splat_web::roles::Roles;
use splat_web::session::{SessionData, sign};
use splat_web::{AppState, Config, router};
use tower::ServiceExt;
use uuid::Uuid;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Acces {
    /// Page publique, ou d'un membre de l'équipe.
    Joueur,
    Staff,
    Admin,
}
use Acces::*;

/// Routes GET sans données de saison : fichiers statiques, connexion, supervision.
const HORS_SUJET: [&str; 9] = [
    "/auth/discord",
    "/auth/discord/callback",
    "/healthz",
    "/app.css",
    "/admin-season.css",
    "/admin-seeding.css",
    "/admin-seeding.js",
    "/favicon.ico",
    "/img/{file}",
];

/// Routes GET déclarées dans `router` : une nouvelle page doit être ajoutée à ce test.
fn routes_get() -> BTreeSet<String> {
    let source: String = include_str!("../src/lib.rs").split_whitespace().collect();
    let router = source.split("pubfnrouter").nth(1).unwrap().split("asyncfnfont").next().unwrap();
    let routes = router.split(".route(\"").skip(1).filter_map(|r| {
        let (path, handlers) = r.split_once('"')?;
        handlers.starts_with(",get(").then(|| path.to_string())
    });
    routes.filter(|p| !HORS_SUJET.contains(&p.as_str()) && !p.starts_with("/fonts/") && !p.starts_with("/img/stages/")).collect()
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn donnees_reservees_absentes_de_toutes_les_pages(db: sqlx::PgPool) {
    let s = Seed::with_guild(db, "guild1").await;
    let now = Timestamp::now();
    // Pré-saison commencée ce lundi : les matchs libres sont ouverts.
    let today = now.in_tz("Europe/Paris").unwrap().date();
    let monday = today - i64::from(today.weekday().to_monday_zero_offset()).days();
    let season = s.season("S1", "registration", &(monday + 4.weeks()).to_string()).await;
    sqlx::query("update seasons set preseason_rounds = 2, preseason_first_monday = $1::text::date, preseason_required = true")
        .bind(monday.to_string())
        .execute(&s.db)
        .await
        .unwrap();
    let container = create_preseason(&s.db, season).await.unwrap().division_id;
    let division = s.division(season, 1).await;
    s.preseason_maps().await;
    let (mut teams, mut captains, mut players) = (vec![], vec![], vec![]);
    for i in 0..5 {
        let (st, users) = s.team_with_players(season, &format!("Équipe {i}"), None, 4).await;
        teams.push(st);
        captains.push(users[0]);
        players.push(users[1]);
    }
    splat_db::seeding::save_first_seeding(&s.db, season, &teams, &[2, 3], None).await.unwrap();
    generate_week_draft(&s.db, season, 1, now).await.unwrap();
    publish_week(&s.db, season, 1, now).await.unwrap();
    let published: Vec<Uuid> = sqlx::query_scalar("select id from matches order by id").fetch_all(&s.db).await.unwrap();
    // Un résultat, un match libre à jouer et un défi en attente.
    for n in 1..=4 {
        s.game(published[0], n, "SZ", "scorch-gorge", "B").await;
    }
    sqlx::query("update matches set status = 'validated' where id = $1").bind(published[0]).execute(&s.db).await.unwrap();
    let c = create_challenge(&s.db, teams[0], teams[4], captains[0], now).await.unwrap();
    let free = accept_challenge(&s.db, c, captains[4], now).await.unwrap();
    create_challenge(&s.db, teams[1], teams[0], captains[1], now).await.unwrap();
    let (invite, _) = splat_db::teams::create_invite(&s.db, teams[0], captains[0], now).await.unwrap();
    let staff = s.user("staff").await;
    let team: Uuid =
        sqlx::query_scalar("select team_id from season_teams where id = $1").bind(teams[0]).fetch_one(&s.db).await.unwrap();

    let mut pages: Vec<(&str, String, Acces)> = vec![
        ("/", "/".into(), Joueur),
        ("/saisons", "/saisons".into(), Joueur),
        ("/saisons/{season_id}", format!("/saisons/{season}"), Joueur),
        ("/divisions/{division_id}", format!("/divisions/{container}"), Joueur),
        ("/divisions/{division_id}", format!("/divisions/{division}"), Joueur),
        ("/equipes", "/equipes".into(), Joueur),
        ("/equipes/{team_id}", format!("/equipes/{team}"), Joueur),
        ("/joueurs/{user_id}", format!("/joueurs/{}", captains[0]), Joueur),
        ("/moi", "/moi".into(), Joueur),
        ("/mon-equipe/nouvelle", "/mon-equipe/nouvelle".into(), Joueur),
        ("/mon-equipe/reinscription/{team_id}", format!("/mon-equipe/reinscription/{team}"), Joueur),
        ("/mon-equipe/inscription/{id}", format!("/mon-equipe/inscription/{}", teams[0]), Joueur),
        ("/invitations/{token}", format!("/invitations/{invite}"), Joueur),
        ("/admin", "/admin".into(), Staff),
        ("/admin/a-traiter", "/admin/a-traiter".into(), Staff),
        ("/admin/organisation", "/admin/organisation".into(), Admin),
        ("/admin/saisons", "/admin/saisons".into(), Admin),
    ];
    for m in published.iter().chain([&free]) {
        pages.push(("/matchs/{match_id}", format!("/matchs/{m}"), Joueur));
        pages.push(("/admin/a-traiter/{match_id}", format!("/admin/a-traiter/{m}"), Staff));
        pages.push(("/admin/a-traiter/{match_id}/parties", format!("/admin/a-traiter/{m}/parties"), Staff));
    }
    for path in ["", "/placement", "/pre-saison", "/pre-saison/semaines/{index}", "/semaines", "/semaines/{index}", "/cloture"] {
        let route: &str = Box::leak(format!("/admin/saisons/{{season_id}}{path}").into_boxed_str());
        pages.push((route, format!("/admin/saisons/{season}{}", path.replace("{index}", "1")), Admin));
    }
    let tested: BTreeSet<String> = pages.iter().map(|p| p.0.to_string()).collect();
    assert_eq!(tested, routes_get(), "chaque page du site doit figurer dans ce test");

    let env: HashMap<String, String> = [
        ("DATABASE_URL", "x"),
        ("SESSION_SECRET", "test-secret"),
        ("DISCORD_CLIENT_ID", "cid"),
        ("DISCORD_CLIENT_SECRET", "csecret"),
        ("DISCORD_REDIRECT_URI", "http://localhost:3000/auth/discord/callback"),
        ("DISCORD_GUILD_ID", "guild1"),
    ]
    .map(|(k, v)| (k.into(), v.into()))
    .into();
    let app = router(AppState::new(s.db.clone(), Config::parse(&env).unwrap()));
    let cookie = |user_id, staff| {
        let roles = Roles { admin: false, staff };
        let data = SessionData { user_id, roles, roles_checked_at: now.as_millisecond() };
        format!("__session={}", sign(&["test-secret".to_string()], &data))
    };
    let viewers = [
        ("visiteur", String::new()),
        ("joueur", cookie(players[0], false)),
        ("capitaine", cookie(captains[0], false)),
        ("staff", cookie(staff, true)),
    ];
    let get = async |uri: &str, cookie: &str| {
        let req = Request::get(uri).header("cookie", cookie).body(Body::empty()).unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        let status = res.status();
        (status, String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap())
    };
    let all = async || {
        let mut out = vec![];
        for (viewer, cookie) in &viewers {
            for (_, uri, acces) in &pages {
                let (status, html) = get(uri, cookie).await;
                out.push((*viewer, uri.clone(), *acces, status, html));
            }
        }
        out
    };

    let before = all().await;
    for (viewer, uri, acces, status, html) in &before {
        let ok = *status == StatusCode::OK;
        match acces {
            // Sans saison à rejoindre, la réinscription n'a pas de page.
            Joueur => assert!(ok || *viewer != "capitaine" || uri.contains("reinscription"), "{viewer} {uri} : {status}"),
            Staff => assert_eq!(ok, *viewer == "staff", "{viewer} {uri} : {status}"),
            Admin => assert!(!ok, "{viewer} {uri} : {status}"),
        }
        let html = html.to_lowercase();
        for secret in [
            "seeding",
            "brouillon",
            "intention",
            "confirmer le niveau",
            "tester la limite",
            "confirm_level",
            "test_limit",
            "provisoire",
            "classement actuel",
            "classement prévu",
            "au repos",
        ] {
            assert!(!html.contains(secret), "« {secret} » : {viewer} {uri}");
        }
        assert!(!html.split(|c: char| !c.is_alphanumeric()).any(|w| w == "elo"), "Elo : {viewer} {uri}");
    }
    let preseason = &before.iter().find(|p| p.1 == format!("/divisions/{container}")).unwrap().4;
    assert!(published.iter().chain([&free]).all(|m| preseason.contains(&format!("/matchs/{m}"))), "{preseason}");
    assert!(preseason.contains("0 – 4") && preseason.contains("match libre") && !preseason.to_lowercase().contains("classement"));

    // Autre seeding, donc autre Elo, et brouillon de la semaine 2 avec un échange : aucune page ne change d'un caractère.
    let elos = async || {
        let c = seeding_comparison(&s.db, season).await.unwrap();
        c.teams.into_iter().map(|t| (t.season_team_id, t.elo as i64)).collect::<HashMap<_, _>>()
    };
    let elos_before = elos().await;
    sqlx::query("update season_teams set preseason_seed = 6 - preseason_seed").execute(&s.db).await.unwrap();
    sqlx::query("update seasons set preseason_division_sizes = '{1,4}'").execute(&s.db).await.unwrap();
    generate_week_draft(&s.db, season, 2, now).await.unwrap();
    let drafts: Vec<(Uuid, Uuid, Uuid)> = sqlx::query_as(
        "select m.id, m.team_a_id, m.team_b_id from matches m join weeks w on w.id = m.week_id where w.published_at is null
         and m.preseason_origin = 'proposed'",
    )
    .fetch_all(&s.db)
    .await
    .unwrap();
    let _ = swap_teams(&s.db, season, 2, drafts[0].1, drafts[1].1, now).await;
    assert_ne!(elos().await, elos_before);
    for (a, b) in before.iter().zip(all().await) {
        assert_eq!((a.0, &a.1, a.3), (b.0, &b.1, b.3));
        assert!(a.4 == b.4, "{} {} dépend du seeding, de l'Elo ou du brouillon", a.0, a.1);
    }

    for (viewer, cookie) in &viewers {
        for (id, ..) in &drafts {
            assert_eq!(get(&format!("/matchs/{id}"), cookie).await.0, StatusCode::NOT_FOUND, "{viewer}");
            // Le staff peut voir un brouillon (SPEC §16) s'il en connaît l'adresse, jamais son intention sur cet écran.
            let (status, html) = get(&format!("/admin/a-traiter/{id}"), cookie).await;
            assert!(*viewer == "staff" || status != StatusCode::OK, "{viewer} : {status}");
            assert!(!html.contains("Confirmer le niveau") && !html.contains("Tester la limite"));
        }
    }
}
