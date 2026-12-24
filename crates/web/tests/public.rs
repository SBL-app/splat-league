//! Pages publiques : rendu des écrans, 404, absence d'id Discord.

use std::collections::HashMap;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use splat_web::{AppState, Config, router};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

async fn id(db: &PgPool, sql: &'static str, binds: &[&str]) -> Uuid {
    let mut query = sqlx::query_scalar::<_, Uuid>(sql);
    for b in binds {
        query = query.bind(*b);
    }
    query.fetch_one(db).await.unwrap()
}

struct World {
    app: Router,
    db: PgPool,
    org: String,
    league: String,
}

async fn world(db: PgPool) -> World {
    let env: HashMap<String, String> = [
        ("DATABASE_URL", "x"),
        ("SESSION_SECRET", "s"),
        ("DISCORD_CLIENT_ID", "c"),
        ("DISCORD_CLIENT_SECRET", "c"),
        ("DISCORD_REDIRECT_URI", "http://localhost/cb"),
        ("DISCORD_GUILD_ID", "g1"),
    ]
    .into_iter()
    .map(|(k, v)| (k.into(), v.into()))
    .collect();
    let org = id(
        &db,
        "insert into organizations (discord_guild_id, name, timezone) values ('g1', 'Ligue', 'Europe/Paris') returning id",
        &[],
    )
    .await
    .to_string();
    let league =
        id(&db, "insert into leagues (organization_id, name) values ($1::uuid, 'L') returning id", &[&org]).await.to_string();
    let app = router(AppState::new(db.clone(), Config::parse(&env).unwrap()));
    World { app, db, org, league }
}

impl World {
    async fn get(&self, uri: &str) -> (StatusCode, String) {
        let res = self.app.clone().oneshot(Request::get(uri).body(Body::empty()).unwrap()).await.unwrap();
        let status = res.status();
        (status, String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap())
    }
    async fn season(&self, name: &str, status: &str) -> String {
        id(&self.db, "insert into seasons (organization_id, league_id, name, first_monday, status) values ($1::uuid, $2::uuid, $3, '2027-01-04', $4::season_status) returning id",
            &[&self.org, &self.league, name, status]).await.to_string()
    }
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn accueil_inscription_deux_equipes_puis_aucune(db: PgPool) {
    let w = world(db).await;
    let (st, html) = w.get("/").await;
    assert_eq!(st, StatusCode::OK);
    assert!(html.contains("Aucune saison pour le moment."));

    let reg = w.season("Printemps", "registration").await;
    let (_, html) = w.get("/").await;
    assert!(html.contains("Aucune équipe inscrite pour l'instant."), "{html}");
    let (_, html) = w.get(&format!("/saisons/{reg}")).await;
    assert!(html.contains("Aucune équipe inscrite pour l'instant"));

    sqlx::query("insert into teams (organization_id, name) values ($1::uuid, 'Zèbres'), ($1::uuid, 'Alpha')")
        .bind(&w.org)
        .execute(&w.db)
        .await
        .ok();
    for name in ["Zèbres", "Alpha"] {
        let t = id(&w.db, "select id from teams where name = $1", &[name]).await.to_string();
        sqlx::query("insert into season_teams (organization_id, season_id, team_id) values ($1::uuid, $2::uuid, $3::uuid)")
            .bind(&w.org)
            .bind(&reg)
            .bind(&t)
            .execute(&w.db)
            .await
            .unwrap();
    }
    for uri in ["/".to_string(), format!("/saisons/{reg}")] {
        let (_, html) = w.get(&uri).await;
        assert!(html.contains("Zèbres") && html.contains("Alpha"), "{uri}: {html}");
        assert!(html.find("Alpha") < html.find("Zèbres"));
    }
    let (_, html) = w.get("/").await;
    assert!(html.contains("2 équipe(s) inscrite(s)") && html.contains("<title>Ligue</title>"));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn division_match_forfait_report_et_pick_ban(db: PgPool) {
    let w = world(db).await;
    let season = w.season("Hiver", "running").await;
    let div = id(&w.db, "insert into divisions (organization_id, season_id, rank, name) values ($1::uuid, $2::uuid, 1, 'Division 1') returning id", &[&w.org, &season]).await.to_string();
    let mut teams = vec![];
    for n in ["Alpha", "Bravo", "Charlie"] {
        let t = id(&w.db, "insert into teams (organization_id, name) values ($1::uuid, $2) returning id", &[&w.org, n])
            .await
            .to_string();
        let st = id(&w.db, "insert into season_teams (organization_id, season_id, team_id, division_id) values ($1::uuid, $2::uuid, $3::uuid, $4::uuid) returning id", &[&w.org, &season, &t, &div]).await.to_string();
        let u = id(
            &w.db,
            "insert into users (discord_id, discord_username) values ($1, $2) returning id",
            &[&format!("SECRET-DISCORD-{n}"), &format!("joueur{n}")],
        )
        .await
        .to_string();
        sqlx::query("insert into roster_entries (organization_id, season_id, season_team_id, user_id, is_captain, joined_at) values ($1::uuid, $2::uuid, $3::uuid, $4::uuid, true, '2020-01-01T00:00:00Z')")
            .bind(&w.org).bind(&season).bind(&st).bind(&u).execute(&w.db).await.unwrap();
        teams.push(st);
    }
    let week = |i: i32, start: &str, end: &str| {
        let (db, org, div) = (w.db.clone(), w.org.clone(), div.clone());
        let (start, end) = (start.to_string(), end.to_string());
        async move {
            let r: (Uuid,) = sqlx::query_as("insert into weeks (organization_id, division_id, index, starts_at, ends_at, kind) values ($1::uuid, $2::uuid, $3, $4::timestamptz, $5::timestamptz, 'regular') returning id")
                .bind(org).bind(div).bind(i).bind(start).bind(end).fetch_one(&db).await.unwrap();
            r.0.to_string()
        }
    };
    let w1 = week(1, "2020-01-06T00:00:00Z", "2020-01-12T23:59:59Z").await;
    let w2 = week(2, "2020-01-01T00:00:00Z", "2099-12-31T00:00:00Z").await;
    let mk = |week: String,
              orig: String,
              a: String,
              b: String,
              status: &'static str,
              loser: Option<&'static str>,
              at: Option<&'static str>| {
        let (db, org, div) = (w.db.clone(), w.org.clone(), div.clone());
        async move {
            let r: (Uuid,) = sqlx::query_as("insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id, status, forfeit_loser, scheduled_at)
                values ($1::uuid, $2::uuid, $3::uuid, $4::uuid, $5::uuid, $6::uuid, $7::match_status, $8, $9::timestamptz) returning id")
                .bind(org).bind(div).bind(week).bind(orig).bind(a).bind(b).bind(status).bind(loser).bind(at).fetch_one(&db).await.unwrap();
            r.0.to_string()
        }
    };
    let played =
        mk(w1.clone(), w1.clone(), teams[0].clone(), teams[1].clone(), "validated", None, Some("2020-01-07T19:30:00Z")).await;
    let forfeit = mk(w1.clone(), w1.clone(), teams[0].clone(), teams[2].clone(), "forfeit", Some("B"), None).await;
    let postponed = mk(w2.clone(), w1.clone(), teams[1].clone(), teams[2].clone(), "scheduled", None, None).await;
    for (n, mode, stage, win) in [
        (0, "SZ", "scorch-gorge", "B"),
        (1, "SZ", "scorch-gorge", "A"),
        (2, "TC", "hammerhead-bridge", "B"),
        (3, "RM", "urchin-underpass", "A"),
        (4, "CB", "scorch-gorge", "A"),
        (5, "TW", "scorch-gorge", "A"),
    ] {
        sqlx::query("insert into games (organization_id, match_id, number, mode, stage, winner) values ($1::uuid, $2::uuid, $3, $4, $5, $6)")
            .bind(&w.org).bind(&played).bind(n).bind(mode).bind(stage).bind(win).execute(&w.db).await.unwrap();
    }
    sqlx::query("insert into pickban_actions (organization_id, match_id, game_number, kind, side, stage, at) values ($1::uuid, $2::uuid, 1, 'ban', 'A', 'scorch-gorge', now())")
        .bind(&w.org).bind(&played).execute(&w.db).await.unwrap();

    let (st, html) = w.get(&format!("/divisions/{div}")).await;
    assert_eq!(st, StatusCode::OK);
    for e in [
        ">Classement</caption>",
        "Semaine 1",
        "Semaine 2",
        "(semaine en cours)",
        "(reporté)",
        "forfait",
        "mar. 07/01 à 20:30",
        "4 – 1",
        "4 – 0",
        "validé",
        "planifié",
        "<a href=\"/\">Accueil</a>",
        "<a href=\"/saisons/",
        &format!("/matchs/{played}"),
    ] {
        assert!(html.contains(e), "{e} absent de {html}");
    }
    assert_eq!(html.matches("(semaine en cours)").count(), 1);
    assert!(!html.contains("SECRET-DISCORD"));

    let (st, html) = w.get(&format!("/matchs/{played}")).await;
    assert_eq!(st, StatusCode::OK);
    for e in [
        "Alpha contre Bravo",
        "Alpha 4 – 1 Bravo",
        "Pick/ban (non comptée)",
        "Défense de zone",
        "Passage Turbot",
        "Pont Esturgeon",
        "Bans et picks",
        "<span>joueurAlpha</span><small>Capitaine</small>",
        "Ban",
    ] {
        assert!(html.contains(e), "{e} absent de {html}");
    }
    assert!(!html.contains("SECRET-DISCORD"));
    let (_, html) = w.get(&format!("/matchs/{forfeit}")).await;
    assert!(html.contains("forfait") && html.contains("4 – 0"), "{html}");
    let (_, html) = w.get(&format!("/matchs/{postponed}")).await;
    assert!(html.contains("reporté, prévu Semaine 1") && html.contains("à planifier"), "{html}");

    let (st, html) = w.get(&format!("/saisons/{season}")).await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        html.contains("Podium de Division 1") && html.contains(&format!("/divisions/{div}")) && html.contains("Semaine 1"),
        "{html}"
    );
    let (_, html) = w.get("/saisons").await;
    assert!(html.contains("Hiver") && html.contains("En cours") && html.contains("<title>Saisons"), "{html}");
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn ids_inconnus_404(db: PgPool) {
    let w = world(db).await;
    for p in ["saisons", "divisions", "matchs"] {
        for bad in [Uuid::new_v4().to_string(), "pas-un-uuid".into()] {
            let (st, html) = w.get(&format!("/{p}/{bad}")).await;
            assert_eq!(st, StatusCode::NOT_FOUND, "/{p}/{bad}");
            assert!(html.contains("introuvable"));
        }
    }
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn saison_brouillon_masquee(db: PgPool) {
    let w = world(db).await;
    let season = w.season("Secrète", "draft").await;
    let div = id(
        &w.db,
        "insert into divisions (organization_id, season_id, rank, name) values ($1::uuid, $2::uuid, 1, 'D') returning id",
        &[&w.org, &season],
    )
    .await;
    let (st, html) = w.get("/saisons").await;
    assert_eq!(st, StatusCode::OK);
    assert!(!html.contains("Secrète"));
    assert_eq!(w.get(&format!("/saisons/{season}")).await.0, StatusCode::NOT_FOUND);
    assert_eq!(w.get(&format!("/divisions/{div}")).await.0, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn equipes_et_joueurs_publics_sans_brouillon_ni_id_discord(db: PgPool) {
    let w = world(db).await;
    let (run, draft) = (w.season("Hiver", "running").await, w.season("Secrète", "draft").await);
    let div = id(&w.db, "insert into divisions (organization_id, season_id, rank, name) values ($1::uuid, $2::uuid, 1, 'Division 1') returning id", &[&w.org, &run]).await.to_string();
    let team = id(&w.db, "insert into teams (organization_id, name) values ($1::uuid, 'Alpha') returning id", &[&w.org])
        .await
        .to_string();
    let hidden = id(&w.db, "insert into teams (organization_id, name) values ($1::uuid, 'Fantômes') returning id", &[&w.org])
        .await
        .to_string();
    let user =
        id(&w.db, "insert into users (discord_id, discord_username) values ('SECRET-DISCORD-1', 'capitaine') returning id", &[])
            .await
            .to_string();
    let draft_div = id(&w.db, "insert into divisions (organization_id, season_id, rank, name) values ($1::uuid, $2::uuid, 1, 'Division secrète') returning id", &[&w.org, &draft]).await.to_string();
    for (season, t, d) in [(&run, &team, &div), (&draft, &hidden, &draft_div)] {
        let st = id(&w.db, "insert into season_teams (organization_id, season_id, team_id, division_id) values ($1::uuid, $2::uuid, $3::uuid, $4::uuid) returning id", &[&w.org, season, t, d]).await.to_string();
        sqlx::query("insert into roster_entries (organization_id, season_id, season_team_id, user_id, is_captain, joined_at) values ($1::uuid, $2::uuid, $3::uuid, $4::uuid, true, '2020-01-01T00:00:00Z')")
            .bind(&w.org).bind(season).bind(&st).bind(&user).execute(&w.db).await.unwrap();
    }
    let (st, html) = w.get("/equipes").await;
    assert_eq!(st, StatusCode::OK);
    assert!(html.contains(&format!("/equipes/{team}")) && html.contains("Hiver") && html.contains("Division 1"), "{html}");
    assert!(!html.contains("Secrète") && !html.contains("Division secrète"));
    let (st, html) = w.get(&format!("/equipes/{team}")).await;
    assert_eq!(st, StatusCode::OK);
    assert!(html.contains("capitaine") && html.contains(&format!("/joueurs/{user}")) && !html.contains("SECRET-DISCORD"));
    let (_, html) = w.get(&format!("/equipes/{hidden}")).await;
    assert!(!html.contains("Secrète"));
    let (st, html) = w.get(&format!("/joueurs/{user}")).await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        html.contains("Hiver")
            && html.contains(&format!("/equipes/{team}"))
            && !html.contains("Secrète")
            && !html.contains("SECRET-DISCORD")
    );
    // Liens depuis la division.
    let (_, html) = w.get(&format!("/divisions/{div}")).await;
    assert!(html.contains(&format!("/equipes/{team}")), "{html}");
    for p in ["equipes", "joueurs"] {
        for bad in [Uuid::new_v4().to_string(), "pas-un-uuid".into()] {
            assert_eq!(w.get(&format!("/{p}/{bad}")).await.0, StatusCode::NOT_FOUND, "/{p}/{bad}");
        }
    }
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn filtre_par_nom_insensible_a_la_casse_et_aux_accents(db: PgPool) {
    let w = world(db).await;
    sqlx::query("insert into teams (organization_id, name) values ($1::uuid, 'Éclair'), ($1::uuid, 'Alpha')")
        .bind(&w.org)
        .execute(&w.db)
        .await
        .unwrap();
    let (_, html) = w.get("/equipes?q=ECLA").await;
    assert!(html.contains("Éclair") && !html.contains(">Alpha<") && html.contains("value=\"ECLA\""), "{html}");
    let (_, html) = w.get("/equipes?q=zzz").await;
    assert!(html.contains("Aucune équipe ne correspond") && !html.contains(">Éclair<"));
    let (_, html) = w.get("/equipes").await;
    assert!(html.contains(">Éclair<") && html.contains(">Alpha<"));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn joueur_passe_par_deux_equipes(db: PgPool) {
    let w = world(db).await;
    let user =
        id(&w.db, "insert into users (discord_id, discord_username) values ('D1', 'nomade') returning id", &[]).await.to_string();
    let mut order = vec![];
    for (i, (name, date, team)) in
        [("Ancienne", "2026-01-05", "Vieux"), ("Récente", "2027-01-04", "Neuf")].into_iter().enumerate()
    {
        let season = id(&w.db, "insert into seasons (organization_id, league_id, name, first_monday, status) values ($1::uuid, $2::uuid, $3, $4::date, 'finished') returning id", &[&w.org, &w.league, name, date]).await.to_string();
        let t = id(&w.db, "insert into teams (organization_id, name) values ($1::uuid, $2) returning id", &[&w.org, team])
            .await
            .to_string();
        let st = id(
            &w.db,
            "insert into season_teams (organization_id, season_id, team_id) values ($1::uuid, $2::uuid, $3::uuid) returning id",
            &[&w.org, &season, &t],
        )
        .await
        .to_string();
        sqlx::query("insert into roster_entries (organization_id, season_id, season_team_id, user_id, joined_at) values ($1::uuid, $2::uuid, $3::uuid, $4::uuid, '2020-01-01T00:00:00Z')")
            .bind(&w.org).bind(&season).bind(&st).bind(&user).execute(&w.db).await.unwrap();
        order.push((i, t));
    }
    let (st, html) = w.get(&format!("/joueurs/{user}")).await;
    assert_eq!(st, StatusCode::OK);
    for (_, t) in &order {
        assert!(html.contains(&format!("/equipes/{t}")), "{html}");
    }
    // Saison la plus récente d'abord.
    assert!(html.find(">Récente<").unwrap() < html.find(">Ancienne<").unwrap(), "{html}");
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn pre_saison_matchs_et_resultats_sans_classement(db: PgPool) {
    use splat_db::preseason::{create_preseason, generate_week_draft, publish_week};
    let w = world(db).await;
    let season = w.season("Hiver", "registration").await;
    sqlx::query("update seasons set preseason_rounds = 2, preseason_first_monday = '2026-12-07' where id = $1::uuid")
        .bind(&season)
        .execute(&w.db)
        .await
        .unwrap();
    for n in ["Alpha", "Bravo", "Charlie"] {
        let t = id(&w.db, "insert into teams (organization_id, name) values ($1::uuid, $2) returning id", &[&w.org, n])
            .await
            .to_string();
        let st = id(
            &w.db,
            "insert into season_teams (organization_id, season_id, team_id) values ($1::uuid, $2::uuid, $3::uuid) returning id",
            &[&w.org, &season, &t],
        )
        .await
        .to_string();
        for p in 0..4 {
            let u = id(
                &w.db,
                "insert into users (discord_id, discord_username) values ($1, $2) returning id",
                &[&format!("SECRET-DISCORD-{n}{p}"), &format!("joueur{n}{p}")],
            )
            .await
            .to_string();
            sqlx::query("insert into roster_entries (organization_id, season_id, season_team_id, user_id, is_captain, joined_at) values ($1::uuid, $2::uuid, $3::uuid, $4::uuid, $5, '2020-01-01T00:00:00Z')")
                .bind(&w.org).bind(&season).bind(&st).bind(&u).bind(p == 0).execute(&w.db).await.unwrap();
        }
    }
    let season_id: Uuid = season.parse().unwrap();
    let teams: Vec<Uuid> = sqlx::query_scalar("select id from season_teams where season_id = $1 order by created_at, id")
        .bind(season_id)
        .fetch_all(&w.db)
        .await
        .unwrap();
    splat_db::seeding::save_first_seeding(&w.db, season_id, &teams, &[3], None).await.unwrap();
    let now: jiff::Timestamp = "2026-12-08T12:00:00Z".parse().unwrap();
    let container = create_preseason(&w.db, season_id).await.unwrap().division_id;

    sqlx::query("insert into week_games (organization_id, week_id, number, mode, stage) select organization_id, id, n, 'SZ', 'scorch-gorge' from weeks, generate_series(1, 7) n where division_id = $1")
        .bind(container).execute(&w.db).await.unwrap();

    let (_, html) = w.get(&format!("/divisions/{container}")).await;
    assert!(html.contains("Aucun match publié."), "{html}");
    let empty = html;

    // Brouillon : la page publique ne change pas.
    generate_week_draft(&w.db, season_id, 1, now).await.unwrap();
    let (_, html) = w.get(&format!("/divisions/{container}")).await;
    assert_eq!(html, empty);
    let draft: Uuid = sqlx::query_scalar("select id from matches where kind = 'preseason'").fetch_one(&w.db).await.unwrap();
    assert_eq!(w.get(&format!("/matchs/{draft}")).await.0, StatusCode::NOT_FOUND);
    publish_week(&w.db, season_id, 1, now).await.unwrap();
    let week_match = |week: i32| {
        let db = w.db.clone();
        async move {
            sqlx::query_scalar::<_, Uuid>("select m.id from matches m join weeks w on w.id = m.week_id where w.index = $1")
                .bind(week)
                .fetch_one(&db)
                .await
                .unwrap()
        }
    };
    let played = week_match(1).await;
    for n in 1..=4 {
        sqlx::query("insert into games (organization_id, match_id, number, mode, stage, winner) values ($1::uuid, $2, $3, 'SZ', 'scorch-gorge', 'A')")
            .bind(&w.org).bind(played).bind(n).execute(&w.db).await.unwrap();
    }
    sqlx::query("update matches set status = 'validated' where id = $1").bind(played).execute(&w.db).await.unwrap();
    generate_week_draft(&w.db, season_id, 2, now).await.unwrap();
    publish_week(&w.db, season_id, 2, now).await.unwrap();
    let unplayed = week_match(2).await;
    sqlx::query("update matches set status = 'not_played' where id = $1").bind(unplayed).execute(&w.db).await.unwrap();

    let (st, html) = w.get(&format!("/divisions/{container}")).await;
    assert_eq!(st, StatusCode::OK);
    for e in [
        "Semaine 1 (pré-saison)",
        "Semaine 2 (pré-saison)",
        "4 – 0",
        "validé",
        "non joué",
        &format!("/matchs/{played}"),
        &format!("<a href=\"/saisons/{season}\">Hiver</a>"),
    ] {
        assert!(html.contains(e), "{e} absent de {html}");
    }
    assert_eq!(html.matches("Au repos cette semaine").count(), 2, "une équipe par semaine publiée");
    assert!(!html.to_lowercase().contains("classement") && !html.contains(">Rang<"), "{html}");
    assert!(!html.contains("SECRET-DISCORD") && !html.contains(">Points<"));

    let (_, html) = w.get(&format!("/saisons/{season}")).await;
    assert!(html.contains(&format!("<a href=\"/divisions/{container}\">Pré-saison</a>")), "{html}");
    let (st, html) = w.get(&format!("/matchs/{played}")).await;
    assert_eq!(st, StatusCode::OK);
    assert!(html.contains("Semaine 1 (pré-saison)") && html.contains(&format!("/divisions/{container}")), "{html}");
}

/// Joueurs de l'ancienne plateforme : visibles sur l'équipe, la division et le match, sans lien vers une page joueur.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn joueurs_sans_compte_de_l_ancienne_plateforme(db: PgPool) {
    let w = world(db).await;
    let season = w.season("Saison I", "finished").await;
    let div = id(&w.db, "insert into divisions (organization_id, season_id, rank, name) values ($1::uuid, $2::uuid, 1, 'Division 1') returning id", &[&w.org, &season]).await.to_string();
    let mut teams = vec![];
    for n in ["Alpha", "Bravo"] {
        let t = id(&w.db, "insert into teams (organization_id, name) values ($1::uuid, $2) returning id", &[&w.org, n])
            .await
            .to_string();
        let st = id(&w.db, "insert into season_teams (organization_id, season_id, team_id, division_id) values ($1::uuid, $2::uuid, $3::uuid, $4::uuid) returning id", &[&w.org, &season, &t, &div]).await.to_string();
        teams.push((t, st));
    }
    let week = id(&w.db, "insert into weeks (organization_id, division_id, index, starts_at, ends_at, kind) values ($1::uuid, $2::uuid, 1, '2020-01-06', '2020-01-12', 'regular') returning id", &[&w.org, &div]).await.to_string();
    let m = id(&w.db, "insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id) values ($1::uuid, $2::uuid, $3::uuid, $3::uuid, $4::uuid, $5::uuid) returning id", &[&w.org, &div, &week, &teams[0].1, &teams[1].1]).await;
    let pages = [format!("/equipes/{}", teams[0].0), format!("/divisions/{div}"), format!("/matchs/{m}")];
    let (_, html) = w.get(&pages[1]).await;
    assert!(!html.contains("Rosters"), "aucun joueur connu : pas de section vide");

    id(&w.db, "insert into legacy_roster (organization_id, season_team_id, legacy_player_id, name, is_captain) values ($1::uuid, $2::uuid, 1, 'Ana <3', true) returning id", &[&w.org, &teams[0].1]).await;
    for uri in &pages {
        let (st, html) = w.get(uri).await;
        assert_eq!(st, StatusCode::OK, "{uri}");
        assert!(html.contains("Ana &#60;3") && html.contains("Capitaine"), "{uri}: {html}");
        assert!(!html.contains("/joueurs/"), "{uri}: pas de page sans compte");
    }
    let (_, html) = w.get(&pages[0]).await;
    assert!(html.contains("1 joueur<") && html.contains("Connecte-toi") && !html.contains("C'était moi"), "{html}");
}
