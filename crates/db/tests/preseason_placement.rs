//! Éligibilité après la pré-saison et forçage par l'admin (SPEC §16).
mod common;

use common::Seed;
use splat_db::Error;
use splat_db::preseason::create_preseason;
use splat_db::preseason_placement::set_preseason_eligibility_override;
use splat_db::second_seeding::seeding_comparison;
use splat_db::seeding::save_first_seeding;
use sqlx::PgPool;
use uuid::Uuid;

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn motifs_et_forcage(db: PgPool) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "registration", "2027-02-01").await;
    sqlx::query(
        "update seasons set preseason_rounds = 2, preseason_first_monday = '2027-01-04', preseason_required = true,
                preseason_min_matches = 2 where id = $1",
    )
    .bind(season)
    .execute(&s.db)
    .await
    .unwrap();
    let mut t = vec![];
    for i in 0..3 {
        t.push(s.team_with_players(season, &format!("T{i}"), None, 4).await.0);
    }
    let container = create_preseason(&s.db, season).await.unwrap().division_id;
    let weeks: Vec<Uuid> = sqlx::query_scalar("select id from weeks where division_id = $1 order by index")
        .bind(container)
        .fetch_all(&s.db)
        .await
        .unwrap();
    save_first_seeding(&s.db, season, &t, &[3], None).await.unwrap();
    // T0 : 2 matchs ; T1 : 1 match et 1 repos, qui ne compte pas ; T2 : 1 match ; tardive : hors du seeding.
    s.played_match(container, weeks[0], t[0], t[1], "preseason", "AAAA", None).await;
    s.played_match(container, weeks[1], t[0], t[2], "preseason", "AAAA", None).await;
    sqlx::query("insert into preseason_byes (organization_id, week_id, season_team_id) values ($1, $2, $3)")
        .bind(s.org)
        .bind(weeks[1])
        .bind(t[1])
        .execute(&s.db)
        .await
        .unwrap();
    let late = s.team_with_players(season, "Tardive", None, 4).await.0;

    let verdicts = async || {
        let c = seeding_comparison(&s.db, season).await.unwrap();
        let ranked = c.teams.into_iter().map(|t| (t.season_team_id, t.ineligible, t.forced));
        let mut v: Vec<_> = ranked.chain(c.unranked.into_iter().map(|t| (t.season_team_id, t.ineligible, t.forced))).collect();
        v.sort_by_key(|(id, ..)| [t[0], t[1], t[2], late].iter().position(|x| x == id));
        v
    };
    let reason = |n: &str| Some(format!("{n} sur 2 requis"));
    let one = reason("1 match joué");
    assert_eq!(
        verdicts().await,
        [(t[0], None, false), (t[1], one.clone(), false), (t[2], one.clone(), false), (late, reason("0 match joué"), false)]
    );

    let admin = s.user("admin").await;
    for id in [t[2], late] {
        set_preseason_eligibility_override(&s.db, season, id, true, admin).await.unwrap();
    }
    let v = verdicts().await;
    assert_eq!(v[1..], [(t[1], one, false), (t[2], None, true), (late, None, true)]);

    // Retrait du forçage : colonnes remises à NULL (check de #20).
    set_preseason_eligibility_override(&s.db, season, t[2], false, admin).await.unwrap();
    let (by, at): (Option<Uuid>, Option<jiff_sqlx::Timestamp>) =
        sqlx::query_as("select preseason_forced_by, preseason_forced_at from season_teams where id = $1")
            .bind(t[2])
            .fetch_one(&s.db)
            .await
            .unwrap();
    assert!(by.is_none() && at.is_none());

    // Équipe inconnue ou d'une autre saison, roster incomplet, saison commencée : refusés.
    let other = s.season("S2", "registration", "2027-06-07").await;
    let foreign = s.team_with_players(other, "X", None, 4).await.0;
    for id in [Uuid::new_v4(), foreign] {
        let r = set_preseason_eligibility_override(&s.db, season, id, true, admin).await;
        assert!(matches!(r, Err(Error::UnknownSeasonTeam(_))));
    }
    assert_eq!(s.count("select count(*) from season_teams where preseason_forced").await, 1);
    let small = s.team_with_players(season, "Petite", None, 3).await.0;
    let r = set_preseason_eligibility_override(&s.db, season, small, true, admin).await;
    assert!(matches!(r, Err(Error::RosterTooSmall { size: 3, .. })));
    s.set_status(season, "running").await;
    let r = set_preseason_eligibility_override(&s.db, season, t[1], true, admin).await;
    assert!(matches!(r, Err(Error::SeasonNotEditable(_))));
}
