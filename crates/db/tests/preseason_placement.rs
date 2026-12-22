//! Proposition et validation du placement en divisions après la pré-saison (#22).
mod common;

use common::Seed;
use splat_db::Error;
use splat_db::preseason::create_preseason;
use splat_db::preseason_placement::*;
use sqlx::PgPool;
use uuid::Uuid;

/// Saison en inscription avec une pré-saison de `rounds` rondes (créée) et `n` équipes de 4 joueurs.
/// Renvoie (seed, saison, conteneur, équipes).
async fn setup(db: PgPool, n: usize, rounds: i32, required: bool, min: Option<i32>) -> (Seed, Uuid, Uuid, Vec<Uuid>) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "registration", "2027-02-01").await;
    sqlx::query(
        "update seasons set preseason_rounds = $2, preseason_first_monday = '2027-01-04', preseason_required = $3,
                preseason_min_matches = $4 where id = $1",
    )
    .bind(season)
    .bind(rounds)
    .bind(required)
    .bind(min)
    .execute(&s.db)
    .await
    .unwrap();
    let mut teams = vec![];
    for i in 0..n {
        teams.push(s.team_with_players(season, &format!("T{i}"), None, 4).await.0);
    }
    let container = create_preseason(&s.db, season).await.unwrap().division_id;
    (s, season, container, teams)
}

async fn week(s: &Seed, container: Uuid, round: i32) -> Uuid {
    sqlx::query_scalar("select id from weeks where division_id = $1 and index = $2")
        .bind(container)
        .bind(round)
        .fetch_one(&s.db)
        .await
        .unwrap()
}

/// Match de pré-saison validé : `a` gagne 4-0.
async fn win(s: &Seed, container: Uuid, round: i32, a: Uuid, b: Uuid) {
    let w = week(s, container, round).await;
    s.played_match(container, w, a, b, "preseason", "AAAA", None).await;
}

async fn bye(s: &Seed, container: Uuid, round: i32, team: Uuid) {
    let w = week(s, container, round).await;
    s.publish(w).await;
    sqlx::query("insert into preseason_byes (organization_id, week_id, season_team_id) values ($1, $2, $3)")
        .bind(s.org)
        .bind(w)
        .bind(team)
        .execute(&s.db)
        .await
        .unwrap();
}

async fn division_of(s: &Seed, st: Uuid) -> Option<Uuid> {
    sqlx::query_scalar("select division_id from season_teams where id = $1").bind(st).fetch_one(&s.db).await.unwrap()
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn remplissage_dans_l_ordre(db: PgPool) {
    let (s, season, c, t) = setup(db, 6, 1, false, None).await;
    win(&s, c, 1, t[0], t[5]).await;
    win(&s, c, 1, t[1], t[4]).await;
    win(&s, c, 1, t[2], t[3]).await;
    let p = propose_season_placement(&s.db, season, &[3, 3]).await.unwrap();
    let mut d1 = p.divisions[0].clone();
    d1.sort();
    let mut top = vec![t[0], t[1], t[2]];
    top.sort();
    assert_eq!(d1, top);
    assert_eq!(p.divisions[1].len(), 3);
    let standings = splat_db::preseason::preseason_standings(&s.db, season).await.unwrap();
    let order: Vec<Uuid> = standings.iter().map(|r| r.team_id).collect();
    assert_eq!(p.divisions.concat(), order);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn non_eligible_bye_et_forcage(db: PgPool) {
    let (s, season, c, t) = setup(db, 4, 2, true, Some(2)).await;
    let (a, b, cc, d) = (t[0], t[1], t[2], t[3]);
    win(&s, c, 1, a, b).await;
    win(&s, c, 1, cc, d).await;
    win(&s, c, 2, a, cc).await;
    // B : 1 match + 1 bye ; D : 1 match.
    bye(&s, c, 2, b).await;
    let p = propose_season_placement(&s.db, season, &[4]).await.unwrap();
    assert_eq!(p.divisions, vec![vec![a, cc]]);
    let mut ineligible = p.ineligible.clone();
    ineligible.sort();
    let mut expected = vec![(b, "1 match joué sur 2 requis".to_string()), (d, "1 match joué sur 2 requis".to_string())];
    expected.sort();
    assert_eq!(ineligible, expected);

    let admin = s.user("admin").await;
    set_preseason_eligibility_override(&s.db, season, d, true, admin).await.unwrap();
    let p = propose_season_placement(&s.db, season, &[4]).await.unwrap();
    assert!(p.divisions[0].contains(&d));
    assert_eq!(p.ineligible, vec![(b, "1 match joué sur 2 requis".to_string())]);

    // Retrait du forçage : colonnes remises à NULL (check de #20).
    set_preseason_eligibility_override(&s.db, season, d, false, admin).await.unwrap();
    let (by, at): (Option<Uuid>, Option<jiff_sqlx::Timestamp>) =
        sqlx::query_as("select preseason_forced_by, preseason_forced_at from season_teams where id = $1")
            .bind(d)
            .fetch_one(&s.db)
            .await
            .unwrap();
    assert!(by.is_none() && at.is_none());
    assert!(matches!(
        set_preseason_eligibility_override(&s.db, season, Uuid::new_v4(), true, admin).await,
        Err(Error::UnknownSeasonTeam(_))
    ));
    // Équipe d'une autre saison : refusée, même si elle existe.
    let other = s.season("S2", "registration", "2027-06-07").await;
    let foreign = s.team_with_players(other, "X", None, 4).await.0;
    assert!(matches!(
        set_preseason_eligibility_override(&s.db, season, foreign, true, admin).await,
        Err(Error::UnknownSeasonTeam(_))
    ));
    let forced: bool = sqlx::query_scalar("select preseason_forced from season_teams where id = $1")
        .bind(foreign)
        .fetch_one(&s.db)
        .await
        .unwrap();
    assert!(!forced);

    // L'admin a le dernier mot : D, non éligible, placée en D1.
    let d1 = s.division(season, 1).await;
    let out = validate_season_placement(&s.db, season, &[(d, Some(d1))]).await.unwrap();
    assert_eq!(out, PlacementOutcome { placed: 1, unplaced: 0, ..Default::default() });
    assert_eq!(division_of(&s, d).await, Some(d1));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn a_placer_sans_match(db: PgPool) {
    let (s, season, c, t) = setup(db, 3, 1, false, None).await;
    win(&s, c, 1, t[0], t[1]).await;
    let p = propose_season_placement(&s.db, season, &[2]).await.unwrap();
    assert_eq!(p.divisions, vec![vec![t[0], t[1]]]);
    assert_eq!(p.to_place, vec![t[2]]);
    assert!(p.ineligible.is_empty());
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn saison_sans_pre_saison(db: PgPool) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "registration", "2027-02-01").await;
    let a = s.team_with_players(season, "A", None, 4).await.0;
    let b = s.team_with_players(season, "B", None, 2).await.0;
    let p = propose_season_placement(&s.db, season, &[2]).await.unwrap();
    assert!(p.divisions.iter().all(Vec::is_empty));
    assert_eq!(p.to_place, vec![a, b]);
    assert!(p.ineligible.is_empty());
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn validation(db: PgPool) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "draft", "2027-02-01").await;
    let d1 = s.division(season, 1).await;
    let a = s.team_with_players(season, "A", None, 4).await.0;
    let b = s.team_with_players(season, "B", None, 4).await.0;
    let small = s.team_with_players(season, "C", None, 3).await.0;

    let out = validate_season_placement(&s.db, season, &[(a, Some(d1))]).await.unwrap();
    assert_eq!(out, PlacementOutcome { placed: 1, unplaced: 0, ..Default::default() });
    assert_eq!(division_of(&s, a).await, Some(d1));
    let out = validate_season_placement(&s.db, season, &[(a, None)]).await.unwrap();
    assert_eq!(out, PlacementOutcome { placed: 0, unplaced: 1, ..Default::default() });
    assert_eq!(division_of(&s, a).await, None);

    // Erreurs : aucune écriture, y compris pour B placée dans le même appel.
    let other = s.season("S2", "draft", "2027-06-07").await;
    let foreign_div = s.division(other, 1).await;
    let foreign_team = s.team_with_players(other, "X", None, 4).await.0;
    sqlx::query("update seasons set preseason_rounds = 1, preseason_first_monday = '2027-01-04' where id = $1")
        .bind(season)
        .execute(&s.db)
        .await
        .unwrap();
    let container = create_preseason(&s.db, season).await.unwrap().division_id;
    let attempt = async |bad: (Uuid, Option<Uuid>)| validate_season_placement(&s.db, season, &[(b, Some(d1)), bad]).await;
    assert!(matches!(attempt((a, Some(foreign_div))).await, Err(Error::DivisionMismatch { .. })));
    assert!(matches!(attempt((a, Some(container))).await, Err(Error::DivisionMismatch { .. })));
    assert!(matches!(attempt((foreign_team, Some(d1))).await, Err(Error::UnknownSeasonTeam(_))));
    assert!(matches!(attempt((Uuid::new_v4(), None)).await, Err(Error::UnknownSeasonTeam(_))));
    assert!(matches!(attempt((small, Some(d1))).await, Err(Error::RosterTooSmall { size: 3, .. })));
    assert_eq!(division_of(&s, b).await, None);

    s.set_status(season, "running").await;
    assert!(matches!(validate_season_placement(&s.db, season, &[(a, Some(d1))]).await, Err(Error::SeasonNotEditable(_))));
    let admin = s.user("admin").await;
    assert!(matches!(set_preseason_eligibility_override(&s.db, season, a, true, admin).await, Err(Error::SeasonNotEditable(_))));
}
