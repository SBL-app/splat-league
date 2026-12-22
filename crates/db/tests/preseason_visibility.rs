//! Un match proposé d'une semaine non publiée n'apparaît nulle part côté joueurs (#223) ; un match libre, si.
//! Un test par famille de lectures, chacun dans les trois états : brouillon, libre, publié.
mod common;

use common::{Seed, at};
use splat_db::bot_events::Origin;
use splat_db::{Error, slots, week_start};
use sqlx::PgPool;
use uuid::Uuid;

const NOW: &str = "2027-01-06T19:30:00Z";

struct World {
    s: Seed,
    container: Uuid,
    week: Uuid,
    /// Brouillon, puis match libre de la même semaine (mêmes équipes).
    draft: Uuid,
    free: Uuid,
    team_a: Uuid,
    captain_a: Uuid,
    captain_b: Uuid,
}

/// Saison en cours : les relances et rappels ne regardent que ce statut. Les deux matchs ont un fil et une heure.
async fn world(db: PgPool, status: &str) -> World {
    let s = Seed::new(db).await;
    let season = s.season("S1", "running", "2027-02-01").await;
    let container: Uuid = sqlx::query_scalar(
        "insert into divisions (organization_id, season_id, kind, rank, name) values ($1, $2, 'preseason', 0, 'Pré-saison') returning id",
    )
    .bind(s.org)
    .bind(season)
    .fetch_one(&s.db)
    .await
    .unwrap();
    let week = s.week(container, 1, "preseason").await;
    let (a, ua) = s.team_with_players(season, "A", None, 4).await;
    let (b, ub) = s.team_with_players(season, "B", None, 4).await;
    let mut ids = vec![];
    for (origin, intent) in [("proposed", Some("confirm_level")), ("free", None)] {
        let id: Uuid = sqlx::query_scalar(
            "insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id, kind, status,
                                  scheduled_at, discord_thread_id, validation_deadline, preseason_origin, preseason_intent)
             values ($1, $2, $3, $3, $4, $5, 'preseason', $6::match_status, '2027-01-06T20:00:00Z', $7, '2027-01-06T10:00:00Z',
                     $7::match_origin, $8::match_intent) returning id",
        )
        .bind(s.org)
        .bind(container)
        .bind(week)
        .bind(a)
        .bind(b)
        .bind(status)
        .bind(origin)
        .bind(intent)
        .fetch_one(&s.db)
        .await
        .unwrap();
        for n in 1..=4 {
            s.game(id, n, "SZ", "scorch-gorge", "A").await;
        }
        ids.push(id);
    }
    World { s, container, week, draft: ids[0], free: ids[1], team_a: a, captain_a: ua[0], captain_b: ub[0] }
}

/// Exécute `read` en brouillon (seul le match libre) puis publié (les deux).
async fn check(w: &World, family: &str, read: impl AsyncFn() -> Vec<Uuid>) {
    assert_eq!(read().await, [w.free], "{family} : brouillon");
    w.s.publish(w.week).await;
    let mut both = read().await;
    both.sort();
    let mut expected = vec![w.draft, w.free];
    expected.sort();
    assert_eq!(both, expected, "{family} : publié");
    sqlx::query("update weeks set published_at = null").execute(&w.s.db).await.unwrap();
}

/// Chaque match lu un par un.
async fn check_each<T>(w: &World, family: &str, read: impl AsyncFn(Uuid) -> Option<T>) {
    check(w, family, async || {
        let mut seen = vec![];
        for m in [w.draft, w.free] {
            if read(m).await.is_some() {
                seen.push(m);
            }
        }
        seen
    })
    .await;
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn pages_publiques(db: PgPool) {
    let w = world(db, "scheduled").await;
    let db = &w.s.db;
    let rest = "insert into preseason_byes (organization_id, week_id, season_team_id) values ($1, $2, $3)";
    sqlx::query(rest).bind(w.s.org).bind(w.week).bind(w.team_a).execute(db).await.unwrap();
    let schedule = async || splat_db::public::division_schedule(db, w.container).await.unwrap().unwrap().weeks.remove(0);
    check(&w, "calendrier", async || schedule().await.matches.iter().map(|m| m.id).collect()).await;
    check_each(&w, "page de match", async |m| splat_db::public::match_page(db, m).await.unwrap()).await;

    let byes = async || {
        let p = splat_db::public::preseason_page(db, w.container).await.unwrap().unwrap();
        (schedule().await.bye.is_some(), p.rows.iter().map(|r| r.row.byes).sum::<i32>())
    };
    assert_eq!(byes().await, (false, 0), "le repos d'un brouillon est caché, au calendrier comme au classement");
    w.s.publish(w.week).await;
    assert_eq!(byes().await, (true, 1));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn statistiques(db: PgPool) {
    use splat_db::stats::*;
    let w = world(db, "validated").await;
    let db = &w.s.db;
    for (m, user) in [(w.draft, w.captain_a), (w.free, w.captain_a)] {
        sqlx::query(
            "insert into game_players (organization_id, match_id, game_number, side, user_id) values ($1, $2, 1, 'A', $3)",
        )
        .bind(w.s.org)
        .bind(m)
        .bind(user)
        .execute(db)
        .await
        .unwrap();
        sqlx::query("insert into pickban_actions (organization_id, match_id, game_number, kind, side, stage, at) values ($1, $2, 1, 'pick', 'A', 'scorch-gorge', now())")
            .bind(w.s.org)
            .bind(m)
            .execute(db)
            .await
            .unwrap();
    }
    let team: Uuid =
        sqlx::query_scalar("select team_id from season_teams where id = $1").bind(w.team_a).fetch_one(db).await.unwrap();
    let read = async || {
        let scope = StatsScope { organization_id: w.s.org, season_id: None, phase: None };
        let t = team_stats(db, scope, team).await.unwrap();
        let d = division_stats(db, scope, None).await.unwrap();
        let p = player_stats(db, scope, w.captain_a).await.unwrap();
        (t.overall.played, t.picks[0].count, d[0].played, d[0].picked, p.overall.played, p.known_games, p.team_games)
    };
    assert_eq!(read().await, (4, 1, 4, 1, 1, 1, 4));
    w.s.publish(w.week).await;
    assert_eq!(read().await, (8, 2, 8, 2, 2, 2, 8));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn fils_discord(db: PgPool) {
    let w = world(db, "scheduled").await;
    let db = &w.s.db;
    check(&w, "membres des fils", async || {
        week_start::current_match_threads(db, at(NOW)).await.unwrap().iter().map(|t| t.0).collect()
    })
    .await;
    // Annonce de la semaine : jamais le match libre, annoncé à son acceptation.
    let announced =
        async || -> Vec<Uuid> { week_start::week_matches(db, w.week).await.unwrap().iter().map(|m| m.match_id).collect() };
    assert!(announced().await.is_empty(), "brouillon");
    w.s.publish(w.week).await;
    assert_eq!(announced().await, [w.draft]);
    sqlx::query("update weeks set published_at = null").execute(db).await.unwrap();
    check_each(&w, "fil d'un match", async |m| week_start::match_thread(db, m).await.unwrap()).await;
    check_each(&w, "invités d'un fil", async |m| week_start::match_thread_members(db, m).await.unwrap().pop()).await;
    check_each(&w, "annonce d'un résultat", async |m| splat_db::notices::match_notice(db, m).await.unwrap()).await;
    sqlx::query("update matches set discord_thread_id = null where id = $1").bind(w.free).execute(db).await.unwrap();
    assert_eq!(splat_db::notices::team_target(db, w.team_a).await.unwrap().thread_id, None, "jamais le fil d'un brouillon");
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn relances_rappels_import_et_echeances(db: PgPool) {
    use splat_db::reminders::*;
    let w = world(db, "scheduled").await;
    let db = &w.s.db;
    check(&w, "rappel", async || reminder_candidates(db, at(NOW)).await.unwrap().iter().map(|c| c.match_id).collect()).await;
    check(&w, "import", async || splat_db::import::matches_in_import_window(db, at("2027-01-06T21:00:00Z")).await.unwrap()).await;
    check_each(&w, "contexte d'import", async |m| splat_db::import::load_import_context(db, m).await.ok()).await;
    let after = at("2027-01-11T12:00:00Z");
    check(&w, "échéance", async || splat_db::postponements::preseason_matches_past_deadline(db, after).await.unwrap()).await;
    let applied = splat_db::postponements::apply_deadline(db, w.draft, after).await;
    assert!(matches!(applied, Err(Error::MatchNotFound)));

    sqlx::query("update matches set status = 'unscheduled'").execute(db).await.unwrap();
    check(&w, "relance", async || nudge_candidates(db, at(NOW)).await.unwrap().iter().map(|c| c.match_id).collect()).await;
    sqlx::query("update matches set status = 'awaiting_validation'").execute(db).await.unwrap();
    assert_eq!(splat_db::scores::auto_validate_scores(db, at(NOW)).await.unwrap(), [w.free]);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn actions_des_joueurs_et_du_staff(db: PgPool) {
    let w = world(db, "unscheduled").await;
    let db = &w.s.db;
    let start = at("2027-01-08T20:00:00Z");
    let propose = async |m| slots::propose_slot(db, m, w.captain_a, start, at(NOW), Origin::Site).await;
    assert!(matches!(propose(w.draft).await, Err(Error::MatchNotFound)));
    propose(w.free).await.unwrap();
    // Créneau posé avant un retour en brouillon : invisible lui aussi.
    w.s.publish(w.week).await;
    propose(w.draft).await.unwrap();
    sqlx::query("update weeks set published_at = null").execute(db).await.unwrap();
    check_each(&w, "créneaux d'un match", async |m| slots::match_slots(db, m).await.unwrap().pop()).await;
    check(&w, "créneaux en attente", async || {
        slots::open_slots_for_user(db, w.captain_b).await.unwrap().iter().map(|s| s.match_id).collect()
    })
    .await;

    assert!(matches!(slots::staff_set_schedule(db, w.draft, start, w.captain_a).await, Err(Error::MatchNotFound)));
    let score = splat_db::scores::submit_score(db, w.draft, w.captain_a, &[], at(NOW)).await;
    assert!(matches!(score, Err(Error::MatchNotFound)));
    let report = splat_db::postponements::request_postponement(db, w.draft, w.captain_a, at(NOW)).await;
    assert!(matches!(report, Err(Error::MatchNotFound)));
    let pickban = splat_db::pickban::start_pickban_match(db, w.draft, w.captain_a, at(NOW)).await;
    assert!(matches!(pickban, Err(Error::MatchNotFound)));
}
