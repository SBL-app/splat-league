//! Défis et matchs libres de pré-saison (#226).
mod common;

use common::{Seed, at};
use splat_db::bot_events::Origin;
use splat_db::postponements::{apply_deadline, preseason_matches_past_deadline};
use splat_db::preseason::create_preseason;
use splat_db::preseason_challenges::*;
use splat_db::reminders::nudge_candidates;
use splat_db::slots::propose_slot;
use splat_db::week_start::current_match_threads;
use splat_db::{ChallengeStatus, Error, MatchStatus};
use sqlx::PgPool;
use uuid::Uuid;

// Pré-saison de 3 semaines à Paris, du lundi 4 janvier 2027 au dimanche 24. MERCREDI : semaine 1.
const MERCREDI: &str = "2027-01-06T12:00:00Z";
const SEMAINE_2: &str = "2027-01-13T12:00:00Z";
const FIN: &str = "2027-01-24T22:59:00Z";
const APRES: &str = "2027-01-24T23:00:00Z";

struct T {
    st: Uuid,
    cap: Uuid,
    player: Uuid,
}

async fn team(s: &Seed, season: Uuid, name: &str, n: usize) -> T {
    let (st, users) = s.team_with_players(season, name, None, n).await;
    T { st, cap: users[0], player: *users.last().unwrap() }
}

async fn setup(db: PgPool) -> (Seed, Uuid, T, T) {
    let s = Seed::new(db).await;
    let season = preseason(&s, "S1").await;
    let (a, b) = (team(&s, season, "A", 4).await, team(&s, season, "B", 4).await);
    (s, season, a, b)
}

async fn preseason(s: &Seed, name: &str) -> Uuid {
    let season = s.season(name, "registration", "2027-02-01").await;
    sqlx::query("update seasons set preseason_rounds = 3, preseason_first_monday = '2027-01-04' where id = $1")
        .bind(season)
        .execute(&s.db)
        .await
        .unwrap();
    create_preseason(&s.db, season).await.unwrap();
    season
}

async fn accepted(s: &Seed, a: &T, b: &T, now: &str) -> Uuid {
    let c = create_challenge(&s.db, a.st, b.st, a.cap, at(now)).await.unwrap();
    accept_challenge(&s.db, c, b.cap, at(now)).await.unwrap()
}

#[sqlx::test]
async fn acceptation_cree_un_match_libre_dans_la_semaine_en_cours(db: PgPool) {
    let (s, _, a, b) = setup(db).await;
    let c = create_challenge(&s.db, a.st, b.st, a.cap, at(MERCREDI)).await.unwrap();
    // Accepté la semaine suivante : c'est cette semaine-là, donc ses cartes, qui compte.
    let m = accept_challenge(&s.db, c, b.cap, at(SEMAINE_2)).await.unwrap();
    let row: (i32, String, String, Option<String>, Uuid, Uuid) = sqlx::query_as(
        "select w.index, m.status::text, m.preseason_origin::text, m.preseason_intent::text, m.team_a_id, m.team_b_id
         from matches m join weeks w on w.id = m.week_id where m.id = $1 and m.kind = 'preseason'",
    )
    .bind(m)
    .fetch_one(&s.db)
    .await
    .unwrap();
    assert_eq!(row, (2, "unscheduled".into(), "free".into(), None, a.st, b.st));
    let events = s.events().await;
    assert_eq!(events[0], ("challenge.created".into(), serde_json::json!({ "challenge_id": c })));
    assert_eq!(events[1], ("challenge.accepted".into(), serde_json::json!({ "match_id": m })));
    // Visible tout de suite, alors que la semaine n'est pas publiée.
    assert_eq!(s.count("select count(*) from weeks where published_at is not null").await, 0);
    let page = splat_db::public::match_page(&s.db, m).await.unwrap().unwrap();
    assert!(page.free);
    assert_eq!(page.deadline.to_jiff(), at("2027-01-24T22:59:59.999Z"));
}

#[sqlx::test]
async fn deux_acceptations_simultanees_un_seul_match(db: PgPool) {
    let (s, _, a, b) = setup(db).await;
    // Deux capitaines dans l'équipe défiée, et des doubles clics.
    sqlx::query("update roster_entries set is_captain = true where user_id = $1").bind(b.player).execute(&s.db).await.unwrap();
    for round in 1..=5 {
        let c = create_challenge(&s.db, a.st, b.st, a.cap, at(MERCREDI)).await.unwrap();
        let clicks = [b.cap, b.player, b.cap, b.player].map(|u| {
            let db = s.db.clone();
            tokio::spawn(async move { accept_challenge(&db, c, u, at(MERCREDI)).await })
        });
        let mut ok = 0;
        for click in clicks {
            match click.await.unwrap() {
                Ok(_) => ok += 1,
                Err(e) => assert!(matches!(e, Error::ChallengeNotPending), "{e}"),
            }
        }
        assert_eq!(ok, 1);
        // Revanches : autant de matchs que de défis acceptés, la même semaine.
        assert_eq!(s.count("select count(*) from matches").await, round);
    }
    assert_eq!(s.count("select count(*) from bot_events where kind = 'challenge.accepted'").await, 5);
}

#[sqlx::test]
async fn defis_croises_simultanes_un_seul_en_attente(db: PgPool) {
    let (s, _, a, b) = setup(db).await;
    let (x, y) = tokio::join!(
        create_challenge(&s.db, a.st, b.st, a.cap, at(MERCREDI)),
        create_challenge(&s.db, b.st, a.st, b.cap, at(MERCREDI))
    );
    let (ok, err) = if x.is_ok() { (x, y) } else { (y, x) };
    assert!(matches!(err, Err(Error::ChallengeExists)), "{err:?}");
    assert!(ok.is_ok());
    assert_eq!(s.count("select count(*) from bot_events").await, 1);
}

#[sqlx::test]
async fn equipes_refusees(db: PgPool) {
    let (s, season, a, b) = setup(db).await;
    let short = team(&s, season, "Courte", 3).await;
    let other_season = preseason(&s, "S2").await;
    let elsewhere = team(&s, other_season, "Ailleurs", 4).await;
    let org2 = Seed::with_guild(s.db.clone(), "g2").await;
    let season2 = preseason(&org2, "S3").await;
    let foreign = team(&org2, season2, "Etrangere", 4).await;

    let go = |from: Uuid, to: Uuid, by: Uuid, now: &'static str| {
        let db = s.db.clone();
        async move { create_challenge(&db, from, to, by, at(now)).await.unwrap_err() }
    };
    assert!(matches!(go(a.st, a.st, a.cap, MERCREDI).await, Error::SelfChallenge));
    assert!(matches!(go(a.st, b.st, a.player, MERCREDI).await, Error::NotCaptain));
    assert!(matches!(go(a.st, Uuid::new_v4(), a.cap, MERCREDI).await, Error::TeamNotFound));
    assert!(matches!(go(a.st, elsewhere.st, a.cap, MERCREDI).await, Error::ChallengeOtherSeason));
    assert!(matches!(go(a.st, foreign.st, a.cap, MERCREDI).await, Error::ChallengeOtherSeason));
    assert!(matches!(go(a.st, short.st, a.cap, MERCREDI).await, Error::ChallengeRosterTooSmall(n) if n == "Courte"));
    assert!(matches!(go(short.st, a.st, short.cap, MERCREDI).await, Error::ChallengeRosterTooSmall(_)));
    for now in ["2027-01-03T22:59:00Z", APRES] {
        assert!(matches!(go(a.st, b.st, a.cap, now).await, Error::PreseasonNotInProgress), "{now}");
    }
    assert_eq!(s.count("select count(*) from preseason_challenges").await, 0);

    // L'acceptation refait les contrôles : ligne incohérente en base, roster descendu, pré-saison finie.
    let bad: Uuid = sqlx::query_scalar(
        "insert into preseason_challenges (organization_id, challenger_id, challenged_id, created_by) values ($1, $2, $3, $4) returning id",
    )
    .bind(s.org)
    .bind(elsewhere.st)
    .bind(b.st)
    .bind(elsewhere.cap)
    .fetch_one(&s.db)
    .await
    .unwrap();
    assert!(matches!(accept_challenge(&s.db, bad, b.cap, at(MERCREDI)).await, Err(Error::ChallengeOtherSeason)));
    let c = create_challenge(&s.db, a.st, b.st, a.cap, at(MERCREDI)).await.unwrap();
    assert!(matches!(accept_challenge(&s.db, c, b.cap, at(APRES)).await, Err(Error::PreseasonNotInProgress)));
    sqlx::query("update roster_entries set left_at = now() where user_id = $1").bind(a.player).execute(&s.db).await.unwrap();
    assert!(matches!(accept_challenge(&s.db, c, b.cap, at(MERCREDI)).await, Err(Error::ChallengeRosterTooSmall(_))));
    s.set_status(season, "finished").await;
    assert!(matches!(accept_challenge(&s.db, c, b.cap, at(MERCREDI)).await, Err(Error::PreseasonNotInProgress)));
    assert_eq!(s.count("select count(*) from matches").await, 0);
    assert_eq!(challenge_notice(&s.db, c).await.unwrap().unwrap().status, ChallengeStatus::Pending);
}

#[sqlx::test]
async fn annuler_et_refuser(db: PgPool) {
    let (s, _, a, b) = setup(db).await;
    let now = at(MERCREDI);
    let c = create_challenge(&s.db, a.st, b.st, a.cap, now).await.unwrap();
    let v = team_challenges(&s.db, b.st, now).await.unwrap().unwrap();
    assert!(v.roster_ok && !v.maps_ready && v.opponents.is_empty() && !v.pending[0].sent && v.pending[0].opponent == "A");
    assert_eq!(challenges_for_user(&s.db, b.cap, now).await.unwrap().len(), 1);
    assert!(challenges_for_user(&s.db, b.player, now).await.unwrap().is_empty(), "capitaines seulement");
    assert!(challenges_for_user(&s.db, b.cap, at(APRES)).await.unwrap().is_empty());

    // Chacun son rôle.
    assert!(matches!(cancel_challenge(&s.db, c, b.cap, now).await, Err(Error::NotCaptain)));
    assert!(matches!(decline_challenge(&s.db, c, a.cap, now).await, Err(Error::NotCaptain)));
    assert!(matches!(accept_challenge(&s.db, c, a.cap, now).await, Err(Error::NotCaptain)));
    cancel_challenge(&s.db, c, a.cap, now).await.unwrap();
    assert!(matches!(accept_challenge(&s.db, c, b.cap, now).await, Err(Error::ChallengeNotPending)));
    assert!(matches!(cancel_challenge(&s.db, Uuid::new_v4(), a.cap, now).await, Err(Error::ChallengeNotFound)));

    // Plus de défi en attente : un nouveau est possible, dans l'autre sens aussi.
    let c = create_challenge(&s.db, b.st, a.st, b.cap, now).await.unwrap();
    decline_challenge(&s.db, c, a.cap, now).await.unwrap();
    let v = team_challenges(&s.db, a.st, now).await.unwrap().unwrap();
    assert!(v.pending.is_empty() && v.matches.is_empty());
    assert_eq!(v.opponents.iter().map(|o| o.name.as_str()).collect::<Vec<_>>(), ["B"]);
    assert_eq!(s.count("select count(*) from matches").await, 0);
    assert!(team_challenges(&s.db, a.st, at(APRES)).await.unwrap().is_none());
}

/// 24 h après un refus avant de redéfier, dans ce sens seulement ; ni l'annulation ni l'acceptation ne bloquent.
#[sqlx::test]
async fn delai_apres_un_refus(db: PgPool) {
    let (s, _, a, b) = setup(db).await;
    let go = |from: &T, to: &T, now: &str| {
        let (db, x, y, cap, now) = (s.db.clone(), from.st, to.st, from.cap, at(now));
        async move { create_challenge(&db, x, y, cap, now).await }
    };
    let c = go(&a, &b, MERCREDI).await.unwrap();
    cancel_challenge(&s.db, c, a.cap, at(MERCREDI)).await.unwrap();
    let c = go(&a, &b, MERCREDI).await.unwrap();
    // Refusé le 6 à 13:00 (Paris) : bloqué jusqu'au 7 à 13:00.
    decline_challenge(&s.db, c, b.cap, at(MERCREDI)).await.unwrap();
    let e = go(&a, &b, "2027-01-07T11:59:59Z").await.unwrap_err();
    assert!(matches!(&e, Error::ChallengeCooldown(t) if t == "07/01 à 13:00"), "{e}");
    for _ in 0..2 {
        let back = go(&b, &a, MERCREDI).await.unwrap();
        accept_challenge(&s.db, back, a.cap, at(MERCREDI)).await.unwrap();
    }
    go(&a, &b, "2027-01-07T12:00:00Z").await.unwrap();
}

#[sqlx::test]
async fn echeance_a_la_fin_de_la_pre_saison(db: PgPool) {
    let (s, _, a, b) = setup(db).await;
    let free = accepted(&s, &a, &b, MERCREDI).await;
    // Match de la semaine 1 publiée, sans origine libre : échéance de sa semaine, inchangée.
    sqlx::query("update weeks set published_at = now()").execute(&s.db).await.unwrap();
    let normal: Uuid = sqlx::query_scalar(
        "insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id, kind)
         select organization_id, division_id, week_id, week_id, team_a_id, team_b_id, 'preseason' from matches where id = $1 returning id",
    )
    .bind(free)
    .fetch_one(&s.db)
    .await
    .unwrap();
    assert_eq!(preseason_matches_past_deadline(&s.db, at(SEMAINE_2)).await.unwrap(), [normal]);
    assert_eq!(apply_deadline(&s.db, free, at(FIN)).await.unwrap(), None);

    // Créneaux jusqu'à la fin de la pré-saison pour le match libre, de la semaine pour l'autre.
    let slot = |m: Uuid, t: &'static str| {
        let (db, cap) = (s.db.clone(), a.cap);
        async move { propose_slot(&db, m, cap, at(t), at(MERCREDI), Origin::Site).await }
    };
    slot(free, "2027-01-22T20:00:00Z").await.unwrap();
    assert!(matches!(slot(free, "2027-01-25T20:00:00Z").await, Err(Error::SlotAfterPreseason)));
    assert!(matches!(slot(normal, "2027-01-22T20:00:00Z").await, Err(Error::SlotOutOfWeek)));

    // Fil suivi jusqu'à la fin ; relance la dernière semaine seulement.
    sqlx::query("update matches set discord_thread_id = '9' where id = $1").bind(free).execute(&s.db).await.unwrap();
    assert_eq!(current_match_threads(&s.db, at(FIN)).await.unwrap(), [(free, "9".to_string())]);
    assert!(current_match_threads(&s.db, at(APRES)).await.unwrap().is_empty());
    assert!(nudge_candidates(&s.db, at(SEMAINE_2)).await.unwrap().is_empty());
    let nudge = nudge_candidates(&s.db, at(FIN)).await.unwrap();
    assert!(nudge.len() == 1 && nudge[0].preseason && nudge[0].week_starts_at.to_jiff() == at("2027-01-17T23:00:00Z"));

    let before = s.events().await.len();
    assert!(preseason_matches_past_deadline(&s.db, at(APRES)).await.unwrap().contains(&free));
    apply_deadline(&s.db, free, at(APRES)).await.unwrap().unwrap();
    let v = splat_db::public::match_page(&s.db, free).await.unwrap().unwrap();
    assert!(v.status == MatchStatus::NotPlayed && v.score.is_none());
    assert_eq!(s.events().await.len(), before, "aucun événement");
    assert_eq!(s.count("select count(*) from postponements").await, 0);
}

/// Dernière semaine en brouillon, saison en inscription, un match proposé et un match libre entre les mêmes équipes :
/// côté joueurs, seul le match libre existe.
#[sqlx::test]
async fn semaine_en_brouillon_seul_le_match_libre_est_visible(db: PgPool) {
    use splat_db::public::{division_schedule, match_page};
    use splat_db::reminders::reminder_candidates;
    use splat_db::stats::{Phase, StatsScope, team_stats};
    const JEUDI: &str = "2027-01-21T12:00:00Z";
    let (s, season, a, b) = setup(db).await;
    let db = &s.db;
    let free = accepted(&s, &a, &b, JEUDI).await;
    let draft: Uuid = sqlx::query_scalar(
        "insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id, kind,
                              preseason_origin, preseason_intent)
         select organization_id, division_id, week_id, week_id, team_a_id, team_b_id, 'preseason', 'proposed', 'test_limit'
         from matches where id = $1 returning id",
    )
    .bind(free)
    .fetch_one(db)
    .await
    .unwrap();
    // Un fil et une heure aux deux : seule la visibilité les distingue.
    sqlx::query("update matches set discord_thread_id = id::text").execute(db).await.unwrap();
    let set = async |status: &'static str| {
        sqlx::query("update matches set status = $1::match_status, scheduled_at = '2027-01-21T12:30:00Z'")
            .bind(status)
            .execute(db)
            .await
            .unwrap();
    };

    let container: Uuid =
        sqlx::query_scalar("select id from divisions where season_id = $1").bind(season).fetch_one(db).await.unwrap();
    let weeks = division_schedule(db, container).await.unwrap().unwrap().weeks;
    assert_eq!(weeks.iter().flat_map(|w| &w.matches).map(|m| m.id).collect::<Vec<_>>(), [free], "calendrier");
    assert!(match_page(db, free).await.unwrap().is_some_and(|p| p.free));
    assert!(match_page(db, draft).await.unwrap().is_none(), "page de match");
    let mine = team_challenges(db, a.st, at(JEUDI)).await.unwrap().unwrap().matches;
    assert_eq!(mine.iter().map(|m| m.id).collect::<Vec<_>>(), [free], "page de l'équipe");
    assert!(free_match_notice(db, draft).await.unwrap().is_none(), "fil d'un match libre");

    let ids = nudge_candidates(db, at(JEUDI)).await.unwrap().iter().map(|c| c.match_id).collect::<Vec<_>>();
    assert_eq!(ids, [free], "relance");
    let ids = current_match_threads(db, at(JEUDI)).await.unwrap().iter().map(|t| t.0).collect::<Vec<_>>();
    assert_eq!(ids, [free], "membres des fils");
    set("scheduled").await;
    let ids = reminder_candidates(db, at(JEUDI)).await.unwrap().iter().map(|c| c.match_id).collect::<Vec<_>>();
    assert_eq!(ids, [free], "rappel");
    assert_eq!(preseason_matches_past_deadline(db, at(APRES)).await.unwrap(), [free], "échéance");
    assert!(matches!(apply_deadline(db, draft, at(APRES)).await, Err(Error::MatchNotFound)));

    for m in [free, draft] {
        for n in 1..=4 {
            s.game(m, n, "SZ", "scorch-gorge", "A").await;
        }
    }
    set("validated").await;
    let team: Uuid = sqlx::query_scalar("select team_id from season_teams where id = $1").bind(a.st).fetch_one(db).await.unwrap();
    let scope = StatsScope { organization_id: s.org, season_id: Some(season), phase: Some(Phase::Preseason) };
    assert_eq!(team_stats(db, scope, team).await.unwrap().overall.played, 4, "statistiques : les manches du match libre seul");
}

/// Compte pour le minimum de matchs, revanches comprises ; un match non joué ne compte pas.
#[sqlx::test]
async fn compte_pour_le_minimum_de_matchs(db: PgPool) {
    let (s, season, a, b) = setup(db).await;
    for i in 0..3 {
        let m = accepted(&s, &a, &b, MERCREDI).await;
        if i < 2 {
            for n in 1..=4 {
                s.game(m, n, "SZ", "scorch-gorge", "A").await;
            }
        }
        let status = if i < 2 { "validated" } else { "not_played" };
        sqlx::query("update matches set status = $2::match_status where id = $1")
            .bind(m)
            .bind(status)
            .execute(&s.db)
            .await
            .unwrap();
    }
    // Seuls les matchs joués comptent : 2 sur les 3 exigés.
    sqlx::query("update seasons set preseason_required = true, preseason_min_matches = 3").execute(&s.db).await.unwrap();
    let order: Vec<_> = sqlx::query_scalar("select id from season_teams order by id").fetch_all(&s.db).await.unwrap();
    splat_db::seeding::save_first_seeding(&s.db, season, &order, &[order.len()], None).await.unwrap();
    let c = splat_db::second_seeding::seeding_comparison(&s.db, season).await.unwrap();
    for t in c.teams.iter().filter(|t| [a.st, b.st].contains(&t.season_team_id)) {
        assert_eq!(t.ineligible.as_deref(), Some("2 matchs joués sur 3 requis"));
    }
}
