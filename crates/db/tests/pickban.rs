mod common;

use common::{Seed, at};
use jiff::{SignedDuration, Timestamp};
use splat_core::pickban::{Action, Phase, PickBanError, available_stages};
use splat_core::{Mode, Side};
use splat_db::pickban::*;
use splat_db::scores::match_result;
use splat_db::week_config::{WeekConfig, WeekPool, set_week_config};
use splat_db::{Error, MatchStatus, PickbanKind};
use sqlx::PgPool;
use uuid::Uuid;

use Side::{A, B};

const POOL: [&str; 4] = ["urchin-underpass", "hammerhead-bridge", "eeltail-alley", "undertow-spillway"];

struct Ctx {
    s: Seed,
    m: Uuid,
    cap_a: Uuid,
    cap_b: Uuid,
}

impl Ctx {
    fn cap(&self, side: Side) -> Uuid {
        if side == A { self.cap_a } else { self.cap_b }
    }
}

/// Match planifié d'une semaine en pick/ban : SZ sur 4 cartes, 1 ban par tour, manche 0 sur scorch-gorge.
async fn ctx(db: PgPool) -> Ctx {
    let s = Seed::new(db).await;
    let season = s.season("S1", "running", "2027-01-04").await;
    let division = s.division(season, 1).await;
    let (ta, ua) = s.team_with_players(season, "a", Some(division), 4).await;
    let (tb, ub) = s.team_with_players(season, "b", Some(division), 4).await;
    let week = s.week(division, 1, "regular").await;
    let config = WeekConfig::Pickban {
        game0_stage: "scorch-gorge".into(),
        bans_per_turn: 1,
        games: (1..=7).map(|n| (n, Mode::SZ)).collect(),
        pools: vec![WeekPool { mode: Mode::SZ, stages: Some(POOL.iter().map(|s| s.to_string()).collect()) }],
    };
    set_week_config(&s.db, week, &config).await.unwrap();
    let m = s.played_match(division, week, ta, tb, "regular", "", None).await;
    sqlx::query("update matches set status = 'scheduled' where id = $1").bind(m).execute(&s.db).await.unwrap();
    Ctx { s, m, cap_a: ua[0], cap_b: ub[0] }
}

fn t0() -> Timestamp {
    at("2027-01-06T20:00:00Z")
}

fn mins(n: i64) -> Timestamp {
    t0() + SignedDuration::from_mins(n)
}

/// Lance le pick/ban et enregistre la manche 0 gagnée par A (à t0) : A doit bannir pour la manche 1.
async fn started(c: &Ctx) {
    start_pickban_match(&c.s.db, c.m, c.cap_b, t0()).await.unwrap();
    record_pickban_step(&c.s.db, c.m, c.cap_b, Action::Result { winner: A }, t0()).await.unwrap();
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn deroule_complet_4_1(db: PgPool) {
    let c = ctx(db).await;
    assert!(matches!(
        record_pickban_step(&c.s.db, c.m, c.cap_a, Action::Result { winner: A }, t0()).await,
        Err(Error::InvalidTransition(_))
    ));
    started(&c).await;
    assert_eq!(matches_with_pickban_in_progress(&c.s.db, c.s.org).await.unwrap(), vec![c.m]);

    let mut winners = [A, B, A, A, A].into_iter();
    let mut n = 1;
    let state = loop {
        let (state, _) = pickban_state(&c.s.db, c.m).await.unwrap();
        let first = available_stages(&state).first().cloned();
        let (by, action) = match state.phase {
            Phase::Ban { by, .. } => (by, Action::Ban { by, stage: first.unwrap() }),
            Phase::Pick { by, .. } => (by, Action::Pick { by, stage: first.unwrap() }),
            Phase::AwaitingResult { .. } => (A, Action::Result { winner: winners.next().unwrap() }),
            Phase::Done { .. } => break state,
        };
        let next = record_pickban_step(&c.s.db, c.m, c.cap(by), action, mins(n)).await.unwrap();
        // Rejeu identique après relecture.
        assert_eq!(pickban_state(&c.s.db, c.m).await.unwrap(), (next, Some(mins(n))));
        n += 1;
    };
    assert_eq!(state.phase, Phase::Done { winner: A });
    assert_eq!(state.games.len(), 6);

    let r = match_result(&c.s.db, c.m).await.unwrap();
    assert_eq!(r.status, MatchStatus::AwaitingValidation);
    let score = r.score.unwrap();
    assert_eq!((score.a, score.b), (4, 1));
    assert_eq!(r.reported_by, Some(c.cap_a));
    assert!(matches_with_pickban_in_progress(&c.s.db, c.s.org).await.unwrap().is_empty());
    assert!(matches!(
        record_pickban_step(&c.s.db, c.m, c.cap_a, Action::Result { winner: A }, mins(n)).await,
        Err(Error::InvalidTransition(_))
    ));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn ban_par_le_mauvais_cote_et_carte_deja_jouee(db: PgPool) {
    let c = ctx(db).await;
    started(&c).await;
    let ban = |by, stage: &str| Action::Ban { by, stage: stage.into() };
    let pick = |by, stage: &str| Action::Pick { by, stage: stage.into() };
    // B n'a pas la main ; B ne peut pas non plus agir au nom de A.
    assert!(matches!(
        record_pickban_step(&c.s.db, c.m, c.cap_b, ban(B, POOL[0]), mins(1)).await,
        Err(Error::PickbanRule(PickBanError::WrongSide))
    ));
    assert!(matches!(
        record_pickban_step(&c.s.db, c.m, c.cap_b, ban(A, POOL[0]), mins(1)).await,
        Err(Error::PickbanRule(PickBanError::WrongSide))
    ));
    let outsider = c.s.user("x").await;
    assert!(matches!(record_pickban_step(&c.s.db, c.m, outsider, ban(A, POOL[0]), mins(1)).await, Err(Error::NotCaptain)));

    record_pickban_step(&c.s.db, c.m, c.cap_a, ban(A, POOL[0]), mins(1)).await.unwrap();
    record_pickban_step(&c.s.db, c.m, c.cap_b, pick(B, POOL[1]), mins(2)).await.unwrap();
    record_pickban_step(&c.s.db, c.m, c.cap_a, Action::Result { winner: B }, mins(3)).await.unwrap();
    // POOL[1] a été jouée en manche 1.
    assert!(matches!(
        record_pickban_step(&c.s.db, c.m, c.cap_b, ban(B, POOL[1]), mins(4)).await,
        Err(Error::PickbanRule(PickBanError::StageUnavailable))
    ));
    record_pickban_step(&c.s.db, c.m, c.cap_b, ban(B, POOL[0]), mins(4)).await.unwrap();
    assert!(matches!(
        record_pickban_step(&c.s.db, c.m, c.cap_a, pick(A, POOL[1]), mins(5)).await,
        Err(Error::PickbanRule(PickBanError::StageUnavailable))
    ));
    assert_eq!(c.s.count("select count(*) from pickban_actions").await, 3);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn ban_puis_pick_expires(db: PgPool) {
    let c = ctx(db).await;
    // Pas de pick/ban en cours : rien à faire.
    assert_eq!(apply_pickban_timeout(&c.s.db, c.m, (1, PickbanKind::Ban), mins(60), || 0.0).await.unwrap(), None);
    started(&c).await;
    let secs = |s: i64| t0() + SignedDuration::from_secs(s);

    // Délai par défaut : 120 s.
    assert_eq!(apply_pickban_timeout(&c.s.db, c.m, (1, PickbanKind::Ban), secs(119), || 0.0).await.unwrap(), None);
    assert_eq!(apply_pickban_timeout(&c.s.db, c.m, (1, PickbanKind::Pick), secs(500), || 0.0).await.unwrap(), None);
    let s = apply_pickban_timeout(&c.s.db, c.m, (1, PickbanKind::Ban), secs(120), || 0.0).await.unwrap().unwrap();
    assert_eq!(s.phase, Phase::Pick { game: 1, by: B });
    assert!(s.bans.is_empty());

    // Phase dépassée, puis pick trop tôt (le délai repart de l'expiration du ban).
    assert_eq!(apply_pickban_timeout(&c.s.db, c.m, (1, PickbanKind::Ban), secs(600), || 0.0).await.unwrap(), None);
    assert_eq!(apply_pickban_timeout(&c.s.db, c.m, (1, PickbanKind::Pick), secs(239), || 0.0).await.unwrap(), None);
    let s = apply_pickban_timeout(&c.s.db, c.m, (1, PickbanKind::Pick), secs(240), || 0.99).await.unwrap().unwrap();
    assert_eq!(s.phase, Phase::AwaitingResult { game: 1, stage: POOL[3].into() });
    assert_eq!(apply_pickban_timeout(&c.s.db, c.m, (1, PickbanKind::Pick), secs(900), || 0.0).await.unwrap(), None);

    // Rejeu à l'identique : la carte tirée est relue, jamais retirée.
    assert_eq!(pickban_state(&c.s.db, c.m).await.unwrap(), (s, Some(secs(240))));
    let rows: Vec<(String, String, Option<String>, bool)> =
        sqlx::query_as("select kind::text, side, stage, timed_out from pickban_actions order by game_number, kind")
            .fetch_all(&c.s.db)
            .await
            .unwrap();
    assert_eq!(rows, vec![("ban".into(), "A".into(), None, true), ("pick".into(), "B".into(), Some(POOL[3].into()), true)]);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn deux_etapes_concurrentes(db: PgPool) {
    let c = ctx(db).await;
    start_pickban_match(&c.s.db, c.m, c.cap_a, t0()).await.unwrap();
    let (ra, rb) = tokio::join!(
        record_pickban_step(&c.s.db, c.m, c.cap_a, Action::Result { winner: A }, t0()),
        record_pickban_step(&c.s.db, c.m, c.cap_b, Action::Result { winner: B }, t0()),
    );
    assert_eq!(ra.is_ok() as u8 + rb.is_ok() as u8, 1, "{ra:?} / {rb:?}");
    assert!(matches!(ra.err().or(rb.err()), Some(Error::PickbanRule(PickBanError::WrongPhase))));
    assert_eq!(c.s.count("select count(*) from games").await, 1);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn demarrage(db: PgPool) {
    let c = ctx(db).await;
    let outsider = c.s.user("x").await;
    assert!(matches!(start_pickban_match(&c.s.db, c.m, outsider, t0()).await, Err(Error::NotCaptain)));
    let config = pickban_config_for_match(&c.s.db, c.m).await.unwrap();
    assert_eq!((config.game0_mode, config.modes.len(), config.pools[&Mode::SZ].len()), (Mode::TW, 7, 4));
    assert_eq!(pickban_state(&c.s.db, c.m).await.unwrap().1, None);
    // Passé « en cours » par l'import avant le lancement : encore lançable, une seule fois.
    sqlx::query("update matches set status = 'in_progress' where id = $1").bind(c.m).execute(&c.s.db).await.unwrap();
    start_pickban_match(&c.s.db, c.m, c.cap_a, t0()).await.unwrap();
    assert!(matches!(start_pickban_match(&c.s.db, c.m, c.cap_a, t0()).await, Err(Error::InvalidTransition(_))));

    // Semaine en cartes imposées : pas de pick/ban.
    let imposed = WeekConfig::Imposed { games: (1..=7).map(|n| (n, Mode::SZ, POOL[0].to_string())).collect() };
    let week: Uuid = sqlx::query_scalar("select week_id from matches where id = $1").bind(c.m).fetch_one(&c.s.db).await.unwrap();
    sqlx::query("update matches set status = 'scheduled' where id = $1").bind(c.m).execute(&c.s.db).await.unwrap();
    set_week_config(&c.s.db, week, &imposed).await.unwrap();
    assert!(matches!(start_pickban_match(&c.s.db, c.m, c.cap_a, t0()).await, Err(Error::NotPickbanMatch)));
    assert!(matches!(pickban_state(&c.s.db, c.m).await, Err(Error::NotPickbanMatch)));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn redemarrage_apres_rattrapage_repart_de_zero(db: PgPool) {
    let c = ctx(db).await;
    started(&c).await;
    record_pickban_step(&c.s.db, c.m, c.cap_a, Action::Ban { by: A, stage: POOL[0].into() }, mins(1)).await.unwrap();

    // Passage en rattrapage (comme `move_to_catchup`), sur une semaine aux cartes différentes, puis replanification.
    let division: Uuid =
        sqlx::query_scalar("select division_id from matches where id = $1").bind(c.m).fetch_one(&c.s.db).await.unwrap();
    let catchup = c.s.week(division, 2, "catchup").await;
    let other = ["mincemeat-metalworks", "inkblot-art-academy", "sturgeon-shipyard"];
    let config = WeekConfig::Pickban {
        game0_stage: "scorch-gorge".into(),
        bans_per_turn: 1,
        games: (1..=7).map(|n| (n, Mode::SZ)).collect(),
        pools: vec![WeekPool { mode: Mode::SZ, stages: Some(other.iter().map(|s| s.to_string()).collect()) }],
    };
    set_week_config(&c.s.db, catchup, &config).await.unwrap();
    sqlx::query("update matches set week_id = $2, status = 'unscheduled' where id = $1")
        .bind(c.m)
        .bind(catchup)
        .execute(&c.s.db)
        .await
        .unwrap();
    sqlx::query("update matches set status = 'scheduled' where id = $1").bind(c.m).execute(&c.s.db).await.unwrap();

    start_pickban_match(&c.s.db, c.m, c.cap_a, mins(60)).await.unwrap();
    let (state, last) = pickban_state(&c.s.db, c.m).await.unwrap();
    assert_eq!(last, None);
    assert!(state.games.is_empty() && state.bans.is_empty());
    assert_eq!(c.s.count("select count(*) from pickban_actions").await + c.s.count("select count(*) from games").await, 0);
    // Pas de délai dépassé hérité de l'ancien déroulé.
    assert_eq!(apply_pickban_timeout(&c.s.db, c.m, (1, PickbanKind::Ban), mins(600), || 0.0).await.unwrap(), None);
    record_pickban_step(&c.s.db, c.m, c.cap_a, Action::Result { winner: A }, mins(61)).await.unwrap();
    record_pickban_step(&c.s.db, c.m, c.cap_a, Action::Ban { by: A, stage: other[0].into() }, mins(62)).await.unwrap();
}
