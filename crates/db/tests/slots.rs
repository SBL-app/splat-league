mod common;

use common::{Seed, at};
use splat_db::bot_events::Origin;
use splat_db::slots::*;
use splat_db::{Error, SlotStatus};
use sqlx::PgPool;
use uuid::Uuid;

struct Fx {
    s: Seed,
    m: Uuid,
    cap_a: Uuid,
    cap_b: Uuid,
    member_a: Uuid,
}

/// Match `unscheduled` dans la semaine du 2027-01-04 au 2027-01-10.
async fn fx(db: PgPool) -> Fx {
    let s = Seed::new(db).await;
    let season = s.season("S1", "running", "2027-01-04").await;
    let div = s.division(season, 1).await;
    let week = s.week(div, 1, "regular").await;
    let (a, ua) = s.team_with_players(season, "A", Some(div), 2).await;
    let (b, ub) = s.team_with_players(season, "B", Some(div), 1).await;
    let m: Uuid = sqlx::query_scalar(
        "insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id)
         values ($1, $2, $3, $3, $4, $5) returning id",
    )
    .bind(s.org)
    .bind(div)
    .bind(week)
    .bind(a)
    .bind(b)
    .fetch_one(&s.db)
    .await
    .unwrap();
    Fx { s, m, cap_a: ua[0], member_a: ua[1], cap_b: ub[0] }
}

const NOW: &str = "2027-01-02T10:00:00Z";

#[sqlx::test]
async fn proposition_puis_acceptation(db: PgPool) {
    let f = fx(db).await;
    let (now, t1, t2) = (at(NOW), at("2027-01-06T20:00:00Z"), at("2027-01-07T20:00:00Z"));
    let s1 = propose_slot(&f.s.db, f.m, f.cap_a, t1, now, Origin::Site).await.unwrap();
    let s2 = propose_slot(&f.s.db, f.m, f.cap_a, t2, now, Origin::Site).await.unwrap();
    assert!(matches!(accept_slot(&f.s.db, s1, f.cap_a, now, Origin::Site).await, Err(Error::NotOpponentCaptain)));
    assert!(matches!(accept_slot(&f.s.db, s1, f.member_a, now, Origin::Site).await, Err(Error::NotCaptain)));

    let open = open_slots_for_user(&f.s.db, f.cap_b).await.unwrap();
    assert_eq!(open.len(), 2);
    assert_eq!(open[0].team_name.as_deref(), Some("A"));
    assert!(open_slots_for_user(&f.s.db, f.cap_a).await.unwrap().is_empty());

    accept_slot(&f.s.db, s1, f.cap_b, now, Origin::Site).await.unwrap();
    let slots = match_slots(&f.s.db, f.m).await.unwrap();
    let status = |id| slots.iter().find(|s| s.id == id).unwrap().status;
    assert_eq!((status(s1), status(s2)), (SlotStatus::Accepted, SlotStatus::Withdrawn));
    let (st, at_): (String, jiff_sqlx::Timestamp) =
        sqlx::query_as("select status::text, scheduled_at from matches where id = $1")
            .bind(f.m)
            .fetch_one(&f.s.db)
            .await
            .unwrap();
    assert_eq!((st.as_str(), at_.to_jiff()), ("scheduled", t1));
    assert!(open_slots_for_user(&f.s.db, f.cap_b).await.unwrap().is_empty());

    // Match planifié : plus de proposition.
    assert!(matches!(propose_slot(&f.s.db, f.m, f.cap_b, t2, now, Origin::Site).await, Err(Error::MatchNotSchedulable)));
}

#[sqlx::test]
async fn refus_de_proposition(db: PgPool) {
    let f = fx(db).await;
    let now = at(NOW);
    let ok = at("2027-01-06T20:00:00Z");
    let outsider = f.s.user("zed").await;
    assert!(matches!(propose_slot(&f.s.db, f.m, f.member_a, ok, now, Origin::Site).await, Err(Error::NotCaptain)));
    assert!(matches!(propose_slot(&f.s.db, f.m, outsider, ok, now, Origin::Site).await, Err(Error::NotCaptain)));
    for bad in ["2027-01-03T20:00:00Z", "2027-01-11T08:00:00Z", "2027-01-02T09:00:00Z"] {
        assert!(
            matches!(propose_slot(&f.s.db, f.m, f.cap_a, at(bad), now, Origin::Site).await, Err(Error::SlotOutOfWeek)),
            "{bad}"
        );
    }
    // Passé : semaine commencée, créneau avant « maintenant ».
    let late = at("2027-01-06T21:00:00Z");
    assert!(matches!(propose_slot(&f.s.db, f.m, f.cap_a, ok, late, Origin::Site).await, Err(Error::SlotOutOfWeek)));
}

#[sqlx::test]
async fn retrait_et_creneau_perime(db: PgPool) {
    let f = fx(db).await;
    let now = at(NOW);
    let t = at("2027-01-06T20:00:00Z");
    let s1 = propose_slot(&f.s.db, f.m, f.cap_a, t, now, Origin::Site).await.unwrap();
    assert!(matches!(withdraw_slot(&f.s.db, s1, f.cap_b).await, Err(Error::NotSlotAuthor)));
    // Créneau passé au moment de l'acceptation.
    assert!(matches!(accept_slot(&f.s.db, s1, f.cap_b, at("2027-01-06T20:00:01Z"), Origin::Site).await, Err(Error::SlotNotOpen)));
    withdraw_slot(&f.s.db, s1, f.cap_a).await.unwrap();
    assert!(matches!(withdraw_slot(&f.s.db, s1, f.cap_a).await, Err(Error::SlotNotOpen)));
    assert!(matches!(accept_slot(&f.s.db, s1, f.cap_b, now, Origin::Site).await, Err(Error::SlotNotOpen)));
}

#[sqlx::test]
async fn staff_fixe_et_deplace(db: PgPool) {
    let f = fx(db).await;
    let now = at(NOW);
    let staff = f.s.user("staff").await;
    propose_slot(&f.s.db, f.m, f.cap_a, at("2027-01-06T20:00:00Z"), now, Origin::Site).await.unwrap();
    let far = at("2027-02-15T18:00:00Z");
    staff_set_schedule(&f.s.db, f.m, far, staff).await.unwrap();
    assert_eq!(match_slots(&f.s.db, f.m).await.unwrap()[0].status, SlotStatus::Withdrawn);
    let later = at("2027-02-16T18:00:00Z");
    staff_set_schedule(&f.s.db, f.m, later, staff).await.unwrap();
    let got: jiff_sqlx::Timestamp =
        sqlx::query_scalar("select scheduled_at from matches where id = $1").bind(f.m).fetch_one(&f.s.db).await.unwrap();
    assert_eq!(got.to_jiff(), later);
    sqlx::query("update matches set status = 'validated' where id = $1").bind(f.m).execute(&f.s.db).await.unwrap();
    assert!(matches!(staff_set_schedule(&f.s.db, f.m, far, staff).await, Err(Error::MatchNotSchedulable)));
}

/// Retrait et acceptation concurrents : jamais de match planifié sur un créneau retiré.
#[sqlx::test]
async fn acceptation_et_retrait_concurrents(db: PgPool) {
    let f = fx(db).await;
    let now = at(NOW);
    for _ in 0..8 {
        sqlx::query("update matches set status = 'unscheduled', scheduled_at = null where id = $1")
            .bind(f.m)
            .execute(&f.s.db)
            .await
            .unwrap();
        let id = propose_slot(&f.s.db, f.m, f.cap_a, at("2027-01-06T20:00:00Z"), now, Origin::Site).await.unwrap();
        let (acc, wd) = tokio::join!(accept_slot(&f.s.db, id, f.cap_b, now, Origin::Site), withdraw_slot(&f.s.db, id, f.cap_a));
        let (slot_status, match_status): (String, String) = sqlx::query_as(
            "select sp.status::text, m.status::text from slot_proposals sp join matches m on m.id = sp.match_id where sp.id = $1",
        )
        .bind(id)
        .fetch_one(&f.s.db)
        .await
        .unwrap();
        assert_eq!(
            acc.is_ok(),
            slot_status == "accepted" && match_status == "scheduled",
            "{acc:?} {wd:?} {slot_status} {match_status}"
        );
        assert_eq!(
            wd.is_ok(),
            slot_status == "withdrawn" && match_status == "unscheduled",
            "{acc:?} {wd:?} {slot_status} {match_status}"
        );
        sqlx::query("update slot_proposals set status = 'withdrawn' where match_id = $1")
            .bind(f.m)
            .execute(&f.s.db)
            .await
            .unwrap();
    }
}

/// Chaque action enfile son événement dans la transaction, avec son origine ; un refus n'enfile rien.
#[sqlx::test]
async fn evenements_enfiles(db: PgPool) {
    let f = fx(db).await;
    let now = at(NOW);
    let s1 = propose_slot(&f.s.db, f.m, f.cap_a, at("2027-01-06T20:00:00Z"), now, Origin::Bot).await.unwrap();
    assert!(propose_slot(&f.s.db, f.m, f.member_a, at("2027-01-06T20:00:00Z"), now, Origin::Bot).await.is_err());
    accept_slot(&f.s.db, s1, f.cap_b, now, Origin::Site).await.unwrap();
    staff_set_schedule(&f.s.db, f.m, at("2027-01-07T20:00:00Z"), f.cap_a).await.unwrap();
    let evs: Vec<(String, serde_json::Value)> =
        sqlx::query_as("select kind, payload from bot_events order by created_at, id").fetch_all(&f.s.db).await.unwrap();
    let (m, s) = (f.m.to_string(), s1.to_string());
    assert_eq!(
        evs,
        [
            ("slot.proposed".into(), serde_json::json!({ "match_id": m, "slot_id": s, "origin": "bot" })),
            ("slot.accepted".into(), serde_json::json!({ "match_id": m, "slot_id": s, "origin": "site" })),
            ("match.scheduled_by_staff".into(), serde_json::json!({ "match_id": m })),
        ]
    );
}
