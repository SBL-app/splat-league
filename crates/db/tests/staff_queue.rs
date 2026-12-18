mod common;

use common::Seed;
use splat_core::postpone::StaffReason;
use splat_db::staff_queue::*;
use sqlx::PgPool;
use uuid::Uuid;

/// Deux divisions, un match contesté en D1 et un match en décision du staff en D2.
async fn seed(db: PgPool) -> (Seed, [Uuid; 2], [Uuid; 2]) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "running", "2027-01-04").await;
    let mut divs = vec![];
    let mut ms = vec![];
    for rank in 1..=2 {
        let d = s.division(season, rank).await;
        let (ta, ua) = s.team_with_players(season, &format!("a{rank}"), Some(d), 1).await;
        let (tb, _) = s.team_with_players(season, &format!("b{rank}"), Some(d), 1).await;
        let w = s.week(d, 1, "regular").await;
        let m = s.played_match(d, w, ta, tb, "regular", "AAAA", None).await;
        if rank == 1 {
            sqlx::query("update matches set status = 'disputed' where id = $1").bind(m).execute(&s.db).await.unwrap();
            sqlx::query("insert into disputes (organization_id, match_id, opened_by, reason) values ($1, $2, $3, 'faux score')")
                .bind(s.org)
                .bind(m)
                .bind(ua[0])
                .execute(&s.db)
                .await
                .unwrap();
        } else {
            sqlx::query("update matches set status = 'staff_decision' where id = $1").bind(m).execute(&s.db).await.unwrap();
        }
        divs.push(d);
        ms.push(m);
    }
    (s, [divs[0], divs[1]], [ms[0], ms[1]])
}

#[sqlx::test]
async fn file_filtree_par_division(db: PgPool) {
    let (s, [d1, d2], [m1, m2]) = seed(db).await;
    let all_d = queue_disputes(&s.db, s.org, None).await.unwrap();
    assert_eq!((all_d.len(), all_d[0].match_id, all_d[0].reason.as_str()), (1, m1, "faux score"));
    assert_eq!(all_d[0].score.map(|x| (x.a, x.b)), Some((4, 0)));
    assert_eq!(all_d[0].opened_by.as_deref(), Some("a10"));
    let all_s = queue_decisions(&s.db, s.org, None).await.unwrap();
    assert_eq!((all_s.len(), all_s[0].match_id, all_s[0].reason), (1, m2, StaffReason::ScheduledNotPlayed));
    assert_eq!(queue_count(&s.db, s.org).await.unwrap(), 2);
    // Un mouvement de joueur en attente du staff compte aussi (lien « À traiter (n) »).
    sqlx::query(
        "insert into roster_moves (organization_id, season_id, kind, user_id, status)
         select $1, season_id, 'add', (select id from users limit 1), 'pending_staff' from divisions where id = $2",
    )
    .bind(s.org)
    .bind(d1)
    .execute(&s.db)
    .await
    .unwrap();
    assert_eq!(queue_count(&s.db, s.org).await.unwrap(), 3);
    // En attente du joueur : pas encore pour le staff, donc non compté.
    sqlx::query(
        "insert into roster_moves (organization_id, season_id, kind, user_id, status)
         select $1, season_id, 'add', (select id from users limit 1), 'pending_player' from divisions where id = $2",
    )
    .bind(s.org)
    .bind(d1)
    .execute(&s.db)
    .await
    .unwrap();
    assert_eq!(queue_count(&s.db, s.org).await.unwrap(), 3);

    assert_eq!(queue_disputes(&s.db, s.org, Some(&[d2])).await.unwrap().len(), 0);
    assert_eq!(queue_decisions(&s.db, s.org, Some(&[d2])).await.unwrap().len(), 1);
    assert_eq!(queue_decisions(&s.db, s.org, Some(&[d1])).await.unwrap().len(), 0);
    assert_eq!(queue_disputes(&s.db, s.org, Some(&[d1, d2])).await.unwrap().len(), 1);
}

#[sqlx::test]
async fn file_cloisonnee_par_organisation(db: PgPool) {
    let (s, _, [m1, _]) = seed(db).await;
    let autre = Seed::with_guild(s.db.clone(), "g2").await;
    assert!(queue_disputes(&s.db, autre.org, None).await.unwrap().is_empty());
    assert!(queue_decisions(&s.db, autre.org, None).await.unwrap().is_empty());
    assert_eq!(queue_count(&s.db, autre.org).await.unwrap(), 0);
    let head = match_head(&mut s.db.acquire().await.unwrap(), m1).await.unwrap().unwrap();
    assert_eq!(head.organization_id, s.org);
}

#[sqlx::test]
async fn referents_des_saisons_non_terminees(db: PgPool) {
    let (s, [d1, _], _) = seed(db).await;
    let u = s.user("ref").await;
    sqlx::query("insert into division_staff (organization_id, division_id, user_id) values ($1, $2, $3)")
        .bind(s.org)
        .bind(d1)
        .bind(u)
        .execute(&s.db)
        .await
        .unwrap();
    assert_eq!(referent_divisions(&s.db, s.org, u).await.unwrap(), vec![d1]);
    sqlx::query("update seasons set status = 'finished'").execute(&s.db).await.unwrap();
    assert!(referent_divisions(&s.db, s.org, u).await.unwrap().is_empty());
}

#[test]
fn raison_decision_staff() {
    use splat_db::{MatchKind::*, WeekKind};
    assert_eq!(staff_reason(Playoff, WeekKind::Playoff, true), StaffReason::PlayoffNotPlayed);
    assert_eq!(staff_reason(Regular, WeekKind::Catchup, true), StaffReason::CatchupNotPlayed);
    assert_eq!(staff_reason(Regular, WeekKind::Regular, true), StaffReason::ScheduledNotPlayed);
    assert_eq!(staff_reason(Regular, WeekKind::Regular, false), StaffReason::BothOverQuota);
}
