mod common;

use common::{Seed, at};
use splat_core::{Game, Mode, Side};
use splat_db::scores::*;
use splat_db::standings::division_standings;
use splat_db::{DisputeStatus, Error, MatchStatus};
use sqlx::PgPool;
use uuid::Uuid;

use Side::{A, B};

struct Ctx {
    s: Seed,
    division: Uuid,
    week: Uuid,
    m: Uuid,
    cap_a: Uuid,
    cap_b: Uuid,
    staff: Uuid,
}

async fn ctx(db: PgPool, map_mode: &str) -> Ctx {
    let s = Seed::new(db).await;
    let season = s.season("S1", "running", "2027-01-04").await;
    let division = s.division(season, 1).await;
    let (ta, ua) = s.team_with_players(season, "a", Some(division), 4).await;
    let (tb, ub) = s.team_with_players(season, "b", Some(division), 4).await;
    let week = s.week(division, 1, "regular").await;
    sqlx::query("update weeks set map_mode = $2::map_mode where id = $1").bind(week).bind(map_mode).execute(&s.db).await.unwrap();
    for n in 1..=7 {
        sqlx::query("insert into week_games (organization_id, week_id, number, mode, stage) values ($1, $2, $3, 'SZ', $4)")
            .bind(s.org)
            .bind(week)
            .bind(n)
            .bind((map_mode == "imposed").then_some("scorch-gorge"))
            .execute(&s.db)
            .await
            .unwrap();
    }
    if map_mode == "pickban" {
        sqlx::query("update weeks set game0_mode = 'TW', game0_stage = 'scorch-gorge' where id = $1")
            .bind(week)
            .execute(&s.db)
            .await
            .unwrap();
        sqlx::query("insert into week_pools (organization_id, week_id, mode, all_stages) values ($1, $2, 'SZ', true)")
            .bind(s.org)
            .bind(week)
            .execute(&s.db)
            .await
            .unwrap();
    }
    let m = s.played_match(division, week, ta, tb, "regular", "", None).await;
    sqlx::query("update matches set status = 'scheduled', forfeit_loser = null where id = $1")
        .bind(m)
        .execute(&s.db)
        .await
        .unwrap();
    let staff = s.user("staff").await;
    Ctx { s, division, week, m, cap_a: ua[0], cap_b: ub[0], staff }
}

fn win4_2() -> Vec<(i32, Side)> {
    [A, B, A, B, A, A].iter().enumerate().map(|(i, w)| (i as i32 + 1, *w)).collect()
}

fn game(number: i32, winner: Side) -> Game {
    Game { number, mode: Mode::SZ, stage: "scorch-gorge".into(), winner }
}

fn four_zero() -> Vec<Game> {
    (1..=4).map(|n| game(n, B)).collect()
}

#[sqlx::test]
async fn saisie_puis_confirmation_adverse(db: PgPool) {
    let c = ctx(db, "imposed").await;
    let now = at("2027-01-06T21:00:00Z");
    submit_score(&c.s.db, c.m, c.cap_a, &win4_2(), now).await.unwrap();
    let r = match_result(&c.s.db, c.m).await.unwrap();
    assert_eq!(r.status, MatchStatus::AwaitingValidation);
    let sc = r.score.unwrap();
    assert_eq!((sc.a, sc.b, sc.winner), (4, 2, A));
    assert_eq!(r.reported_by, Some(c.cap_a));
    assert_eq!(r.validation_deadline, Some(at("2027-01-07T21:00:00Z")));
    assert_eq!(r.games.len(), 6);

    assert!(matches!(confirm_score(&c.s.db, c.m, c.cap_a, now).await, Err(Error::NotOpponentCaptain)));
    let outsider = c.s.user("x").await;
    assert!(matches!(confirm_score(&c.s.db, c.m, outsider, now).await, Err(Error::NotOpponentCaptain)));
    confirm_score(&c.s.db, c.m, c.cap_b, now).await.unwrap();
    assert_eq!(
        c.s.events().await,
        [
            ("match.score_submitted".to_string(), serde_json::json!({ "match_id": c.m })),
            ("match.result_final".to_string(), serde_json::json!({ "match_id": c.m, "corrected": false }))
        ]
    );
    assert_eq!(match_result(&c.s.db, c.m).await.unwrap().status, MatchStatus::Validated);
    assert!(matches!(confirm_score(&c.s.db, c.m, c.cap_b, now).await, Err(Error::InvalidTransition(_))));
    assert!(matches!(submit_score(&c.s.db, c.m, c.cap_a, &win4_2(), now).await, Err(Error::MatchNotPlayable)));

    let st = division_standings(&c.s.db, c.division).await.unwrap().unwrap();
    assert_eq!(st.rows.iter().map(|r| r.row.played).sum::<i32>(), 2, "match validé compté");
}

#[sqlx::test]
async fn saisie_refusee(db: PgPool) {
    let c = ctx(db, "imposed").await;
    let now = at("2027-01-06T21:00:00Z");
    let s = &c.s.db;
    let (a3b2, gap) = (vec![(1, A), (2, A), (3, A), (4, B), (5, B)], vec![(1, A), (2, A), (4, A)]);
    assert!(matches!(submit_score(s, c.m, c.cap_a, &a3b2, now).await, Err(Error::InvalidScore(_))));
    assert!(matches!(submit_score(s, c.m, c.cap_a, &gap, now).await, Err(Error::InvalidScore(_))));
    assert!(matches!(submit_score(s, c.m, c.staff, &win4_2(), now).await, Err(Error::NotCaptain)));
    assert_eq!(match_result(s, c.m).await.unwrap().status, MatchStatus::Scheduled);
}

#[sqlx::test]
async fn semaine_pickban_ou_non_configuree(db: PgPool) {
    let c = ctx(db, "pickban").await;
    let now = at("2027-01-06T21:00:00Z");
    assert!(matches!(submit_score(&c.s.db, c.m, c.cap_a, &win4_2(), now).await, Err(Error::PickbanMatch)));

    sqlx::query("update weeks set map_mode = 'imposed' where id = $1").bind(c.week).execute(&c.s.db).await.unwrap();
    sqlx::query("delete from week_games where week_id = $1").bind(c.week).execute(&c.s.db).await.unwrap();
    assert!(matches!(submit_score(&c.s.db, c.m, c.cap_a, &win4_2(), now).await, Err(Error::WeekNotConfigured)));
}

#[sqlx::test]
async fn contestation_puis_decision_staff(db: PgPool) {
    let c = ctx(db, "imposed").await;
    let now = at("2027-01-06T21:00:00Z");
    submit_score(&c.s.db, c.m, c.cap_a, &win4_2(), now).await.unwrap();
    assert!(matches!(contest_score(&c.s.db, c.m, c.cap_b, "  ", now).await, Err(Error::EmptyReason)));
    assert!(matches!(contest_score(&c.s.db, c.m, c.cap_a, "non", now).await, Err(Error::NotOpponentCaptain)));
    contest_score(&c.s.db, c.m, c.cap_b, "mauvais score", now).await.unwrap();
    let ev = c.s.events().await;
    assert_eq!(ev[0].0, "match.score_submitted");
    assert_eq!((ev.len(), ev[1].0.as_str(), &ev[1].1["match_id"]), (2, "dispute.opened", &serde_json::json!(c.m)));
    assert_eq!(match_result(&c.s.db, c.m).await.unwrap().status, MatchStatus::Disputed);
    assert_eq!(open_disputes(&c.s.db, c.s.org, None).await.unwrap().len(), 1);
    assert_eq!(open_disputes(&c.s.db, c.s.org, Some(c.division)).await.unwrap().len(), 1);
    assert!(open_disputes(&c.s.db, c.s.org, Some(Uuid::nil())).await.unwrap().is_empty());

    staff_set_result(&c.s.db, c.m, c.staff, Outcome::Games(four_zero()), Some("capture vue"), now).await.unwrap();
    let last = c.s.events().await.pop().unwrap();
    assert_eq!(last.0, "match.result_final");
    assert_eq!(last.1["corrected"], serde_json::json!(false));
    let r = match_result(&c.s.db, c.m).await.unwrap();
    assert_eq!(r.status, MatchStatus::Validated);
    let sc = r.score.unwrap();
    assert_eq!((sc.a, sc.b), (0, 4));
    let d = r.dispute.unwrap();
    assert_eq!((d.status, d.resolved_by, d.resolution.as_deref()), (DisputeStatus::Resolved, Some(c.staff), Some("capture vue")));
    assert!(open_disputes(&c.s.db, c.s.org, None).await.unwrap().is_empty());
}

#[sqlx::test]
async fn litige_rejete_score_conserve(db: PgPool) {
    let c = ctx(db, "imposed").await;
    let now = at("2027-01-06T21:00:00Z");
    assert!(matches!(resolve_dispute_keep_score(&c.s.db, c.m, c.staff, "x").await, Err(Error::InvalidTransition(_))));
    submit_score(&c.s.db, c.m, c.cap_a, &win4_2(), now).await.unwrap();
    contest_score(&c.s.db, c.m, c.cap_b, "non", now).await.unwrap();
    assert!(matches!(resolve_dispute_keep_score(&c.s.db, c.m, c.staff, "  ").await, Err(Error::EmptyReason)));
    resolve_dispute_keep_score(&c.s.db, c.m, c.staff, "score correct").await.unwrap();
    let r = match_result(&c.s.db, c.m).await.unwrap();
    assert_eq!((r.status, r.score.unwrap().a), (MatchStatus::Validated, 4));
    assert_eq!(r.dispute.unwrap().status, DisputeStatus::Resolved);
}

#[sqlx::test]
async fn validation_automatique(db: PgPool) {
    let c = ctx(db, "imposed").await;
    let now = at("2027-01-06T21:00:00Z");
    submit_score(&c.s.db, c.m, c.cap_a, &win4_2(), now).await.unwrap();
    assert!(auto_validate_scores(&c.s.db, at("2027-01-07T20:59:59Z")).await.unwrap().is_empty());
    assert_eq!(c.s.events().await, [("match.score_submitted".to_string(), serde_json::json!({ "match_id": c.m }))]);
    assert_eq!(auto_validate_scores(&c.s.db, at("2027-01-07T21:00:00Z")).await.unwrap(), [c.m]);
    assert!(auto_validate_scores(&c.s.db, at("2027-01-08T00:00:00Z")).await.unwrap().is_empty());
    // L'annonce est enfilée par le service, une seule fois.
    assert_eq!(
        c.s.events().await.pop().unwrap(),
        ("match.result_final".to_string(), serde_json::json!({ "match_id": c.m, "corrected": false }))
    );
    assert_eq!(c.s.events().await.len(), 2);
    assert_eq!(match_result(&c.s.db, c.m).await.unwrap().status, MatchStatus::Validated);
}

#[sqlx::test]
async fn forfait_staff_puis_correction(db: PgPool) {
    let c = ctx(db, "imposed").await;
    let now = at("2027-01-06T21:00:00Z");
    staff_set_result(&c.s.db, c.m, c.staff, Outcome::Forfeit(A), None, now).await.unwrap();
    let r = match_result(&c.s.db, c.m).await.unwrap();
    assert_eq!((r.status, r.score.unwrap().winner), (MatchStatus::Forfeit, B));
    staff_set_result(&c.s.db, c.m, c.staff, Outcome::Games((1..=4).map(|n| game(n, A)).collect()), None, now).await.unwrap();
    let r = match_result(&c.s.db, c.m).await.unwrap();
    assert_eq!((r.status, r.score.unwrap().winner), (MatchStatus::Validated, A));
    let bad = Outcome::Games(vec![game(1, A)]);
    assert!(matches!(staff_set_result(&c.s.db, c.m, c.staff, bad, None, now).await, Err(Error::InvalidScore(_))));
}

#[sqlx::test]
async fn file_staff_decision(db: PgPool) {
    let c = ctx(db, "imposed").await;
    assert!(matches_awaiting_staff(&c.s.db, c.s.org, None).await.unwrap().is_empty());
    sqlx::query("update matches set status = 'staff_decision' where id = $1").bind(c.m).execute(&c.s.db).await.unwrap();
    assert_eq!(matches_awaiting_staff(&c.s.db, c.s.org, Some(c.division)).await.unwrap().len(), 1);
}

#[sqlx::test]
async fn auteur_plus_capitaine_et_echeance(db: PgPool) {
    let c = ctx(db, "imposed").await;
    let now = at("2027-01-06T21:00:00Z");
    submit_score(&c.s.db, c.m, c.cap_a, &win4_2(), now).await.unwrap();
    // L'auteur perd le rôle de capitaine ; un autre joueur de son équipe le devient.
    sqlx::query("update roster_entries set is_captain = false where user_id = $1").bind(c.cap_a).execute(&c.s.db).await.unwrap();
    let new_cap: Uuid = sqlx::query_scalar(
        "update roster_entries set is_captain = true where id = (select id from roster_entries
           where season_team_id = (select team_a_id from matches where id = $1) and not is_captain limit 1) returning user_id",
    )
    .bind(c.m)
    .fetch_one(&c.s.db)
    .await
    .unwrap();
    assert!(matches!(confirm_score(&c.s.db, c.m, new_cap, now).await, Err(Error::NotOpponentCaptain)));
    assert!(matches!(contest_score(&c.s.db, c.m, new_cap, "non", now).await, Err(Error::NotOpponentCaptain)));

    // Échéance passée : plus de confirmation ni de contestation, seule la tâche automatique valide.
    let late = at("2027-01-07T21:00:00Z");
    assert!(matches!(confirm_score(&c.s.db, c.m, c.cap_b, late).await, Err(Error::InvalidTransition(_))));
    assert!(matches!(contest_score(&c.s.db, c.m, c.cap_b, "non", late).await, Err(Error::InvalidTransition(_))));
    confirm_score(&c.s.db, c.m, c.cap_b, at("2027-01-07T20:59:59Z")).await.unwrap();
}

#[sqlx::test]
async fn correction_staff_conserve_manche_0(db: PgPool) {
    let c = ctx(db, "pickban").await;
    let now = at("2027-01-06T21:00:00Z");
    sqlx::query("insert into games (organization_id, match_id, number, mode, stage, winner) values ($1, $2, 0, 'TW', 'scorch-gorge', 'A')")
        .bind(c.s.org)
        .bind(c.m)
        .execute(&c.s.db)
        .await
        .unwrap();
    for outcome in [Outcome::Games(four_zero()), Outcome::Forfeit(A)] {
        staff_set_result(&c.s.db, c.m, c.staff, outcome, None, now).await.unwrap();
        let n: i64 = sqlx::query_scalar("select count(*) from games where match_id = $1 and number = 0")
            .bind(c.m)
            .fetch_one(&c.s.db)
            .await
            .unwrap();
        assert_eq!(n, 1);
    }
}
