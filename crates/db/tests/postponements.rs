mod common;

use common::{Seed, at};
use splat_core::Side;
use splat_core::postpone::{DeadlineOutcome, StaffReason};
use splat_db::postponements::*;
use splat_db::{Error, PostponementStatus};
use sqlx::PgPool;
use uuid::Uuid;

struct World {
    s: Seed,
    division: Uuid,
    week: Uuid,
    catchup: Uuid,
    a: Uuid,
    b: Uuid,
    cap_a: Uuid,
    cap_b: Uuid,
    m: Uuid,
}

const NOW: &str = "2027-01-05T10:00:00Z";
const AFTER: &str = "2027-02-01T10:00:00Z";

async fn insert_match(s: &Seed, division: Uuid, week: Uuid, a: Uuid, b: Uuid, kind: &str) -> Uuid {
    sqlx::query_scalar(
        "insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id, kind, playoff_round, playoff_position)
         values ($1, $2, $3, $3, $4, $5, $6::match_kind, $7, $8) returning id",
    )
    .bind(s.org)
    .bind(division)
    .bind(week)
    .bind(a)
    .bind(b)
    .bind(kind)
    .bind((kind == "playoff").then_some(1))
    .bind((kind == "playoff").then_some(0))
    .fetch_one(&s.db)
    .await
    .unwrap()
}

async fn world(db: PgPool) -> World {
    let s = Seed::new(db).await;
    let season = s.season("S1", "running", "2027-01-04").await;
    let division = s.division(season, 1).await;
    let week = s.week(division, 1, "regular").await;
    let catchup = s.week(division, 5, "catchup").await;
    sqlx::query("update weeks set ends_at = '2027-03-01T00:00:00Z' where id = $1").bind(catchup).execute(&s.db).await.unwrap();
    let (a, ua) = s.team_with_players(season, "A", Some(division), 2).await;
    let (b, ub) = s.team_with_players(season, "B", Some(division), 2).await;
    let m = insert_match(&s, division, week, a, b, "regular").await;
    World { s, division, week, catchup, a, b, cap_a: ua[0], cap_b: ub[0], m }
}

async fn week_of(w: &World, m: Uuid) -> (Uuid, Uuid, String) {
    sqlx::query_as("select week_id, original_week_id, status::text from matches where id = $1")
        .bind(m)
        .fetch_one(&w.s.db)
        .await
        .unwrap()
}

/// Ajoute `n` reports approuvés à l'équipe sur des matchs fictifs.
async fn use_quota(w: &World, team: Uuid, n: usize) {
    for _ in 0..n {
        sqlx::query(
            "insert into postponements (organization_id, match_id, season_team_id, status) values ($1, $2, $3, 'approved')",
        )
        .bind(w.s.org)
        .bind(w.m)
        .bind(team)
        .execute(&w.s.db)
        .await
        .unwrap();
    }
}

#[sqlx::test]
async fn report_complet(db: PgPool) {
    let w = world(db).await;
    let now = at(NOW);
    let p = request_postponement(&w.s.db, w.m, w.cap_a, now).await.unwrap();
    assert_eq!(team_postpone_ctx(&w.s.db, w.a).await.unwrap().pending, 1);
    // la demandeuse ne peut pas répondre à sa propre demande
    assert!(matches!(respond_to_postponement(&w.s.db, p, w.cap_a, true).await, Err(Error::NotCaptain)));
    assert!(matches!(decide_postponement(&w.s.db, p, w.cap_b, true, now).await, Err(Error::PostponementWrongState)));
    let requested = ("postponement.requested".to_string(), serde_json::json!({ "match_id": w.m, "postponement_id": p }));
    assert_eq!(w.s.events().await, std::slice::from_ref(&requested));
    respond_to_postponement(&w.s.db, p, w.cap_b, true).await.unwrap();
    assert_eq!(
        w.s.events().await,
        [
            requested,
            ("postponement.pending_staff".to_string(), serde_json::json!({ "postponement_id": p })),
            ("postponement.answered".to_string(), serde_json::json!({ "match_id": w.m, "postponement_id": p, "accepted": true })),
        ]
    );
    assert!(matches!(respond_to_postponement(&w.s.db, p, w.cap_b, true).await, Err(Error::PostponementWrongState)));
    let pending = pending_postponements(&w.s.db, w.s.org, Some(w.division)).await.unwrap();
    assert_eq!((pending.len(), pending[0].id, pending[0].team_name.as_str()), (1, p, "A"));
    assert!(pending_postponements(&w.s.db, w.s.org, Some(Uuid::new_v4())).await.unwrap().is_empty());
    decide_postponement(&w.s.db, p, Uuid::new_v4(), true, now).await.unwrap();
    assert_eq!(
        w.s.events().await.pop().unwrap(),
        ("postponement.decided".to_string(), serde_json::json!({ "match_id": w.m, "postponement_id": p, "approved": true }))
    );
    assert_eq!(week_of(&w, w.m).await, (w.catchup, w.week, "unscheduled".into()));
    let ps = postponements_of_match(&w.s.db, w.m).await.unwrap();
    assert_eq!((ps.len(), ps[0].status), (1, PostponementStatus::Approved));
    assert!(pending_postponements(&w.s.db, w.s.org, None).await.unwrap().is_empty());
    // déjà en rattrapage
    assert!(matches!(request_postponement(&w.s.db, w.m, w.cap_b, now).await, Err(Error::AlreadyInCatchup)));
}

#[sqlx::test]
async fn report_planifie_retire_les_creneaux(db: PgPool) {
    let w = world(db).await;
    sqlx::query("update matches set status = 'scheduled', scheduled_at = '2027-01-06T20:00:00Z' where id = $1")
        .bind(w.m)
        .execute(&w.s.db)
        .await
        .unwrap();
    sqlx::query("insert into slot_proposals (organization_id, match_id, proposed_by, starts_at) values ($1, $2, $3, '2027-01-07T20:00:00Z')")
        .bind(w.s.org)
        .bind(w.m)
        .bind(w.cap_a)
        .execute(&w.s.db)
        .await
        .unwrap();
    let p = request_postponement(&w.s.db, w.m, w.cap_b, at(NOW)).await.unwrap();
    respond_to_postponement(&w.s.db, p, w.cap_a, true).await.unwrap();
    decide_postponement(&w.s.db, p, Uuid::new_v4(), true, at(NOW)).await.unwrap();
    assert_eq!(week_of(&w, w.m).await.2, "unscheduled");
    assert_eq!(w.s.count("select count(*) from matches where scheduled_at is not null").await, 0);
    assert_eq!(w.s.count("select count(*) from slot_proposals where status = 'withdrawn'").await, 1);
}

#[sqlx::test]
async fn refus_adverse_et_staff(db: PgPool) {
    let w = world(db).await;
    let now = at(NOW);
    let p = request_postponement(&w.s.db, w.m, w.cap_a, now).await.unwrap();
    respond_to_postponement(&w.s.db, p, w.cap_b, false).await.unwrap();
    let kinds: Vec<String> = w.s.events().await.into_iter().map(|e| e.0).collect();
    assert_eq!(kinds, ["postponement.requested", "postponement.answered"], "un refus n'arrive pas au staff");
    assert_eq!(week_of(&w, w.m).await.0, w.week);
    // refusé : ne consomme plus de quota, on peut redemander
    assert_eq!(team_postpone_ctx(&w.s.db, w.a).await.unwrap().used, 0);
    let p = request_postponement(&w.s.db, w.m, w.cap_a, now).await.unwrap();
    respond_to_postponement(&w.s.db, p, w.cap_b, true).await.unwrap();
    decide_postponement(&w.s.db, p, Uuid::new_v4(), false, now).await.unwrap();
    assert_eq!(w.s.events().await.pop().unwrap().1["approved"], false);
    assert_eq!(week_of(&w, w.m).await.0, w.week);
    assert!(matches!(decide_postponement(&w.s.db, p, Uuid::new_v4(), true, now).await, Err(Error::PostponementWrongState)));
}

#[sqlx::test]
async fn quota_et_droits(db: PgPool) {
    let w = world(db).await;
    let now = at(NOW);
    let outsider = w.s.user("zed").await;
    assert!(matches!(request_postponement(&w.s.db, w.m, outsider, now).await, Err(Error::NotCaptain)));
    let simple = w.s.user("joueur").await;
    let season: Uuid =
        sqlx::query_scalar("select season_id from season_teams where id = $1").bind(w.a).fetch_one(&w.s.db).await.unwrap();
    w.s.roster(season, w.a, simple, false).await;
    assert!(matches!(request_postponement(&w.s.db, w.m, simple, now).await, Err(Error::NotCaptain)));
    // 2ᵉ en attente refusé
    request_postponement(&w.s.db, w.m, w.cap_a, now).await.unwrap();
    assert!(matches!(request_postponement(&w.s.db, w.m, w.cap_a, now).await, Err(Error::PostponeQuota)));
    // 3ᵉ report refusé
    use_quota(&w, w.b, 2).await;
    assert!(matches!(request_postponement(&w.s.db, w.m, w.cap_b, now).await, Err(Error::PostponeQuota)));
    // match déjà joué
    sqlx::query("update matches set status = 'validated' where id = $1").bind(w.m).execute(&w.s.db).await.unwrap();
    assert!(matches!(request_postponement(&w.s.db, w.m, w.cap_a, now).await, Err(Error::MatchNotPostponable)));
}

#[sqlx::test]
async fn playoff_non_reportable(db: PgPool) {
    let w = world(db).await;
    let pw = w.s.week(w.division, 9, "playoff").await;
    let m = insert_match(&w.s, w.division, pw, w.a, w.b, "playoff").await;
    assert!(matches!(request_postponement(&w.s.db, m, w.cap_a, at(NOW)).await, Err(Error::PostponeQuota)));
}

#[sqlx::test]
async fn echeance_report_automatique_idempotent(db: PgPool) {
    let w = world(db).await;
    let now = at(AFTER);
    assert_eq!(apply_deadline(&w.s.db, w.m, at(NOW)).await.unwrap(), None, "semaine pas échue");
    assert_eq!(apply_deadline(&w.s.db, w.m, now).await.unwrap(), Some(DeadlineOutcome::AutoPostpone));
    assert_eq!(
        w.s.events().await,
        [("match.deadline_applied".to_string(), serde_json::json!({ "match_id": w.m, "outcome": "auto_postpone" }))]
    );
    assert_eq!(week_of(&w, w.m).await, (w.catchup, w.week, "unscheduled".into()));
    let ps = postponements_of_match(&w.s.db, w.m).await.unwrap();
    assert_eq!(ps.len(), 2);
    assert!(ps.iter().all(|p| p.automatic && p.status == PostponementStatus::Approved));
    assert_eq!(team_postpone_ctx(&w.s.db, w.a).await.unwrap().used, 1);
    assert_eq!(team_postpone_ctx(&w.s.db, w.b).await.unwrap().used, 1);
    assert_eq!(apply_deadline(&w.s.db, w.m, now).await.unwrap(), None);
    assert_eq!(postponements_of_match(&w.s.db, w.m).await.unwrap().len(), 2);
}

#[sqlx::test]
async fn echeance_forfait_hors_quota(db: PgPool) {
    let w = world(db).await;
    use_quota(&w, w.a, 2).await;
    let now = at(AFTER);
    assert_eq!(apply_deadline(&w.s.db, w.m, now).await.unwrap(), Some(DeadlineOutcome::Forfeit { loser: Side::A }));
    assert_eq!(
        w.s.events().await,
        [
            ("match.result_final".to_string(), serde_json::json!({ "match_id": w.m, "corrected": false })),
            ("match.deadline_applied".to_string(), serde_json::json!({ "match_id": w.m, "outcome": "forfeit", "loser": "A" })),
        ]
    );
    let (_, _, status) = week_of(&w, w.m).await;
    assert_eq!(status, "forfeit");
    let loser: String =
        sqlx::query_scalar("select forfeit_loser from matches where id = $1").bind(w.m).fetch_one(&w.s.db).await.unwrap();
    assert_eq!(loser, "A");
    assert_eq!(apply_deadline(&w.s.db, w.m, now).await.unwrap(), None);
}

#[sqlx::test]
async fn echeance_forfait_b_et_double_hors_quota(db: PgPool) {
    let w = world(db).await;
    use_quota(&w, w.b, 2).await;
    let now = at(AFTER);
    assert_eq!(apply_deadline(&w.s.db, w.m, now).await.unwrap(), Some(DeadlineOutcome::Forfeit { loser: Side::B }));
    let m2 = insert_match(&w.s, w.division, w.week, w.b, w.a, "regular").await;
    use_quota(&w, w.a, 2).await;
    let staff = Some(DeadlineOutcome::StaffDecision { reason: StaffReason::BothOverQuota });
    assert_eq!(apply_deadline(&w.s.db, m2, now).await.unwrap(), staff);
    let events = w.s.events().await;
    assert_eq!(
        events[events.len() - 2..],
        [
            ("match.staff_decision".to_string(), serde_json::json!({ "match_id": m2, "reason": "both_over_quota" })),
            (
                "match.deadline_applied".to_string(),
                serde_json::json!({ "match_id": m2, "outcome": "staff_decision", "reason": "both_over_quota" })
            ),
        ]
    );
    assert_eq!(week_of(&w, m2).await.2, "staff_decision");
}

#[sqlx::test]
async fn echeance_planifie_rattrapage_playoff(db: PgPool) {
    let w = world(db).await;
    let now = at(AFTER);
    let staff = |reason| Some(DeadlineOutcome::StaffDecision { reason });
    sqlx::query("update matches set status = 'in_progress', scheduled_at = '2027-01-06T20:00:00Z' where id = $1")
        .bind(w.m)
        .execute(&w.s.db)
        .await
        .unwrap();
    assert_eq!(apply_deadline(&w.s.db, w.m, now).await.unwrap(), staff(StaffReason::ScheduledNotPlayed));
    let m2 = insert_match(&w.s, w.division, w.catchup, w.a, w.b, "regular").await;
    assert_eq!(apply_deadline(&w.s.db, m2, at("2027-04-01T00:00:00Z")).await.unwrap(), staff(StaffReason::CatchupNotPlayed));
    let pw = w.s.week(w.division, 9, "playoff").await;
    let m3 = insert_match(&w.s, w.division, pw, w.a, w.b, "playoff").await;
    assert_eq!(apply_deadline(&w.s.db, m3, now).await.unwrap(), staff(StaffReason::PlayoffNotPlayed));
    // statut terminal : sans effet
    assert_eq!(apply_deadline(&w.s.db, m3, now).await.unwrap(), None);
}

/// Pré-saison (#27) : « non joué », sans report, forfait ni événement, même hors saison en cours.
#[sqlx::test]
async fn echeance_preseason_non_joue_sans_autre_ecriture(db: PgPool) {
    let w = world(db).await;
    sqlx::query("update seasons set status = 'registration'").execute(&w.s.db).await.unwrap();
    let m = insert_match(&w.s, w.division, w.week, w.a, w.b, "preseason").await;
    // Semaine publiée : un match proposé suit l'échéance de sa semaine (un match libre, celle de la pré-saison).
    let publish = "update weeks set kind = 'preseason', published_at = now() where id = $1";
    sqlx::query(publish).bind(w.week).execute(&w.s.db).await.unwrap();
    assert_eq!(apply_deadline(&w.s.db, m, at(AFTER)).await.unwrap(), Some(DeadlineOutcome::NotPlayed));
    assert_eq!(week_of(&w, m).await, (w.week, w.week, "not_played".into()));
    assert_eq!(w.s.count("select count(*) from postponements").await, 0);
    assert_eq!(w.s.count("select count(*) from matches where forfeit_loser is not null").await, 0);
    assert_eq!(w.s.count("select count(*) from bot_events").await, 0);
    assert_eq!(apply_deadline(&w.s.db, m, at(AFTER)).await.unwrap(), None);
}

#[sqlx::test]
async fn demandes_restantes_rejetees_au_deplacement(db: PgPool) {
    let w = world(db).await;
    let now = at(NOW);
    // deux demandes sur le même match ; le staff en approuve une
    let pa = request_postponement(&w.s.db, w.m, w.cap_a, now).await.unwrap();
    let pb = request_postponement(&w.s.db, w.m, w.cap_b, now).await.unwrap();
    respond_to_postponement(&w.s.db, pa, w.cap_b, true).await.unwrap();
    respond_to_postponement(&w.s.db, pb, w.cap_a, true).await.unwrap();
    decide_postponement(&w.s.db, pa, Uuid::new_v4(), true, now).await.unwrap();
    assert_eq!(team_postpone_ctx(&w.s.db, w.b).await.unwrap().pending, 0);
    assert_eq!(team_postpone_ctx(&w.s.db, w.b).await.unwrap().used, 0);
    assert!(matches!(decide_postponement(&w.s.db, pb, Uuid::new_v4(), true, now).await, Err(Error::PostponementWrongState)));
}

#[sqlx::test]
async fn demande_obsolete_rejetee_a_la_validation(db: PgPool) {
    let w = world(db).await;
    let now = at(NOW);
    let p = request_postponement(&w.s.db, w.m, w.cap_a, now).await.unwrap();
    respond_to_postponement(&w.s.db, p, w.cap_b, true).await.unwrap();
    sqlx::query("update matches set week_id = $2 where id = $1").bind(w.m).bind(w.catchup).execute(&w.s.db).await.unwrap();
    decide_postponement(&w.s.db, p, Uuid::new_v4(), true, now).await.unwrap();
    let ps = postponements_of_match(&w.s.db, w.m).await.unwrap();
    assert_eq!(ps[0].status, PostponementStatus::Rejected);
    assert_eq!(team_postpone_ctx(&w.s.db, w.a).await.unwrap().pending, 0);
}

#[sqlx::test]
async fn demandes_simultanees_une_seule_en_attente(db: PgPool) {
    let w = world(db).await;
    let m2 = insert_match(&w.s, w.division, w.week, w.a, w.b, "regular").await;
    let now = at(NOW);
    let (r1, r2) =
        tokio::join!(request_postponement(&w.s.db, w.m, w.cap_a, now), request_postponement(&w.s.db, m2, w.cap_a, now));
    assert_eq!([r1.is_ok(), r2.is_ok()].iter().filter(|b| **b).count(), 1);
    assert_eq!(team_postpone_ctx(&w.s.db, w.a).await.unwrap().pending, 1);
}

#[sqlx::test]
async fn echeance_pas_avant_la_derniere_milliseconde(db: PgPool) {
    let w = world(db).await;
    let ends = at("2027-01-10T23:59:59Z");
    assert_eq!(apply_deadline(&w.s.db, w.m, ends).await.unwrap(), None);
    assert!(apply_deadline(&w.s.db, w.m, ends + std::time::Duration::from_millis(1)).await.unwrap().is_some());
}

#[sqlx::test]
async fn demande_avec_un_pool_a_une_connexion(db: PgPool) {
    let w = world(db).await;
    let pool =
        sqlx::postgres::PgPoolOptions::new().max_connections(1).connect_with((*w.s.db.connect_options()).clone()).await.unwrap();
    let r = tokio::time::timeout(std::time::Duration::from_secs(5), request_postponement(&pool, w.m, w.cap_a, at(NOW))).await;
    assert!(matches!(r, Ok(Ok(_))), "{r:?}");
}

#[sqlx::test]
async fn decision_et_reponse_concurrentes_sans_interblocage(db: PgPool) {
    let w = world(db).await;
    let now = at(NOW);
    let p1 = request_postponement(&w.s.db, w.m, w.cap_a, now).await.unwrap();
    respond_to_postponement(&w.s.db, p1, w.cap_b, true).await.unwrap();
    let p2 = request_postponement(&w.s.db, w.m, w.cap_b, now).await.unwrap();
    let (d, r) = tokio::join!(
        decide_postponement(&w.s.db, p1, Uuid::new_v4(), true, now),
        respond_to_postponement(&w.s.db, p2, w.cap_a, true)
    );
    assert!(d.is_ok(), "{d:?}");
    assert!(matches!(r, Ok(()) | Err(Error::PostponementWrongState)), "{r:?}");
}

#[sqlx::test]
async fn echeance_ignore_les_saisons_non_en_cours(db: PgPool) {
    let w = world(db).await;
    let now = at(AFTER);
    assert_eq!(matches_past_deadline(&w.s.db, now).await.unwrap(), [w.m]);
    sqlx::query("update seasons set status = 'finished' where id = (select season_id from divisions where id = $1)")
        .bind(w.division)
        .execute(&w.s.db)
        .await
        .unwrap();
    assert!(matches_past_deadline(&w.s.db, now).await.unwrap().is_empty());
    assert_eq!(apply_deadline(&w.s.db, w.m, now).await.unwrap(), None, "appel direct : aucune sanction");
    assert_eq!(week_of(&w, w.m).await, (w.week, w.week, "unscheduled".into()));
}

#[sqlx::test]
async fn file_staff_des_reports(db: PgPool) {
    let w = world(db).await;
    let p = request_postponement(&w.s.db, w.m, w.cap_a, at(NOW)).await.unwrap();
    assert!(queue_postponements(&w.s.db, w.s.org, None).await.unwrap().is_empty(), "pas encore accepté par l'adversaire");
    respond_to_postponement(&w.s.db, p, w.cap_b, true).await.unwrap();
    let q = queue_postponements(&w.s.db, w.s.org, Some(&[w.division])).await.unwrap();
    assert_eq!(q.len(), 1);
    assert_eq!((q[0].id, q[0].match_id, q[0].requested_by.as_str(), q[0].catchup_index), (p, w.m, "A", Some(5)));
    assert_eq!((q[0].team_a.as_str(), q[0].team_b.as_str()), ("A", "B"));
    assert!(queue_postponements(&w.s.db, w.s.org, Some(&[Uuid::new_v4()])).await.unwrap().is_empty());
    assert!(queue_postponements(&w.s.db, Uuid::new_v4(), None).await.unwrap().is_empty());
    assert_eq!(postponement_organization(&w.s.db, p).await.unwrap(), Some(w.s.org));
    assert_eq!(postponement_organization(&w.s.db, Uuid::new_v4()).await.unwrap(), None);
    assert_eq!(splat_db::staff_queue::queue_count(&w.s.db, w.s.org).await.unwrap(), 1);
}

#[sqlx::test]
async fn report_staff_hors_quota(db: PgPool) {
    let w = world(db).await;
    sqlx::query("update matches set status = 'staff_decision' where id = $1").bind(w.m).execute(&w.s.db).await.unwrap();
    let db = w.s.db.clone();
    let ctx = |t| {
        let db = db.clone();
        async move {
            let c = team_postpone_ctx(&db, t).await.unwrap();
            (c.used, c.pending)
        }
    };
    // A a déjà un report approuvé ; état de B sans demande, puis B demande un report resté sans réponse.
    use_quota(&w, w.a, 1).await;
    let (a_before, b_without) = (ctx(w.a).await, ctx(w.b).await);
    sqlx::query(
        "insert into postponements (organization_id, match_id, season_team_id, status) values ($1, $2, $3, 'pending_team')",
    )
    .bind(w.s.org)
    .bind(w.m)
    .bind(w.b)
    .execute(&w.s.db)
    .await
    .unwrap();
    let rows = w.s.count("select count(*) from postponements").await;
    staff_postpone(&w.s.db, w.m, Uuid::new_v4(), at(NOW)).await.unwrap();
    assert_eq!(week_of(&w, w.m).await, (w.catchup, w.week, "unscheduled".into()));
    assert_eq!(w.s.count("select count(*) from postponements").await, rows, "aucune ligne créée");
    assert_eq!(w.s.count("select count(*) from postponements where status = 'pending_team'").await, 0, "demande rejetée");
    assert_eq!(ctx(w.a).await, a_before, "autre équipe inchangée");
    assert_eq!(ctx(w.b).await, b_without, "demandeuse revenue à l'état sans demande");
    assert_eq!(
        w.s.events().await,
        [("postponement.decided".to_string(), serde_json::json!({ "match_id": w.m, "postponement_id": null, "approved": true }))]
    );
    assert!(matches!(staff_postpone(&w.s.db, w.m, Uuid::new_v4(), at(NOW)).await, Err(Error::AlreadyInCatchup)));
}

#[sqlx::test]
async fn report_staff_sans_ligne_postponements(db: PgPool) {
    let w = world(db).await;
    staff_postpone(&w.s.db, w.m, Uuid::new_v4(), at(NOW)).await.unwrap();
    assert_eq!(week_of(&w, w.m).await.0, w.catchup);
    assert!(postponements_of_match(&w.s.db, w.m).await.unwrap().is_empty());
    let (a, b) = (team_postpone_ctx(&w.s.db, w.a).await.unwrap(), team_postpone_ctx(&w.s.db, w.b).await.unwrap());
    assert_eq!((a.used, a.pending, b.used, b.pending), (0, 0, 0, 0));
    sqlx::query("update matches set status = 'validated' where id = $1").bind(w.m).execute(&w.s.db).await.unwrap();
    assert!(matches!(staff_postpone(&w.s.db, w.m, Uuid::new_v4(), at(NOW)).await, Err(Error::MatchNotPostponable)));
}

/// Match terminé avant la réponse adverse : l'accord est refusé (rien au staff), le refus reste possible.
#[sqlx::test]
async fn accord_refuse_sur_match_termine(db: PgPool) {
    let w = world(db).await;
    let p = request_postponement(&w.s.db, w.m, w.cap_a, at(NOW)).await.unwrap();
    sqlx::query("update matches set status = 'validated' where id = $1").bind(w.m).execute(&w.s.db).await.unwrap();
    assert!(matches!(respond_to_postponement(&w.s.db, p, w.cap_b, true).await, Err(Error::MatchNotPostponable)));
    assert_eq!(w.s.count("select count(*) from bot_events where kind = 'postponement.pending_staff'").await, 0);
    respond_to_postponement(&w.s.db, p, w.cap_b, false).await.unwrap();
    assert_eq!(team_postpone_ctx(&w.s.db, w.a).await.unwrap().pending, 0);
}
