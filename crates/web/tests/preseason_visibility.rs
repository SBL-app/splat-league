//! Pages publiques et semaine de pré-saison (#225) : un brouillon ne change aucune page ; publiée, l'intention reste cachée.
#[path = "../../db/tests/common/mod.rs"]
mod common;

use std::collections::HashMap;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{Seed, at};
use http_body_util::BodyExt;
use splat_db::preseason::{create_preseason, generate_week_draft, publish_week, swap_teams};
use splat_web::{AppState, Config, router};
use tower::ServiceExt;
use uuid::Uuid;

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn brouillon_absent_des_pages_publiques_et_intention_jamais_montree(db: sqlx::PgPool) {
    let s = Seed::with_guild(db, "guild1").await;
    let season = s.season("S1", "registration", "2027-02-01").await;
    sqlx::query("update seasons set preseason_rounds = 2, preseason_first_monday = '2027-01-04'").execute(&s.db).await.unwrap();
    let container = create_preseason(&s.db, season).await.unwrap().division_id;
    s.preseason_maps().await;
    let (mut teams, mut pages) = (vec![], vec!["/".into(), "/saisons".into(), "/equipes".into()]);
    pages.extend([format!("/saisons/{season}"), format!("/divisions/{container}")]);
    for i in 0..5 {
        let (st, users) = s.team_with_players(season, &format!("Équipe {i}"), None, 4).await;
        let team: Uuid =
            sqlx::query_scalar("select team_id from season_teams where id = $1").bind(st).fetch_one(&s.db).await.unwrap();
        pages.extend([format!("/equipes/{team}"), format!("/joueurs/{}", users[0])]);
        teams.push(st);
    }
    splat_db::seeding::save_first_seeding(&s.db, season, &teams, &[2, 3], None).await.unwrap();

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
    let get = async |uri: &str| {
        let res = app.clone().oneshot(Request::get(uri).body(Body::empty()).unwrap()).await.unwrap();
        let status = res.status();
        (status, String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap())
    };
    let all = async || {
        let mut out = vec![];
        for p in &pages {
            let (status, html) = get(p).await;
            assert_eq!(status, StatusCode::OK, "{p}");
            out.push((p.clone(), html));
        }
        out
    };

    let before = all().await;
    let now = at("2027-01-05T12:00:00Z");
    generate_week_draft(&s.db, season, 1, now).await.unwrap();
    let ids: Vec<Uuid> = sqlx::query_scalar("select id from matches").fetch_all(&s.db).await.unwrap();
    assert_eq!(ids.len(), 2);
    let rest: Uuid = sqlx::query_scalar("select season_team_id from preseason_byes").fetch_one(&s.db).await.unwrap();
    let _ = swap_teams(&s.db, season, 1, rest, teams[0], now).await;
    assert_eq!(all().await, before, "ni match, ni repos, ni intention avant la publication");
    for id in &ids {
        assert_eq!(get(&format!("/matchs/{id}")).await.0, StatusCode::NOT_FOUND);
    }

    publish_week(&s.db, season, 1, now).await.unwrap();
    let mut after = all().await;
    assert_ne!(after, before, "publiée : visible");
    for id in &ids {
        let (status, html) = get(&format!("/matchs/{id}")).await;
        assert_eq!(status, StatusCode::OK);
        after.push((format!("/matchs/{id}"), html));
    }
    for (page, html) in after {
        let html = html.to_lowercase();
        for secret in ["intention", "confirmer le niveau", "tester la limite", "confirm_level", "test_limit", "seeding", "écart"]
        {
            assert!(!html.contains(secret), "« {secret} » dans {page}");
        }
    }
}
