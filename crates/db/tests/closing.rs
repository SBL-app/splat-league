mod common;

use common::{Seed, at};
use splat_db::closing::*;
use splat_db::standings::division_standings;
use splat_db::{Error, SeasonStatus};
use sqlx::PgPool;
use uuid::Uuid;

struct World {
    s: Seed,
    season: Uuid,
    division: Uuid,
    /// A, B, C (égalité circulaire) puis D (dernier).
    teams: [Uuid; 4],
}

/// Saison en cours : A bat B, B bat C, C bat A (4-2 à chaque fois), D perd contre A, B et C 0-4.
async fn world(db: PgPool) -> World {
    let s = Seed::new(db).await;
    let season = s.season("S1", "running", "2027-01-04").await;
    let division = s.division(season, 1).await;
    let mut teams = [Uuid::nil(); 4];
    for (i, name) in ["A", "B", "C", "D"].iter().enumerate() {
        teams[i] = s.team_with_players(season, name, Some(division), 0).await.0;
    }
    let [a, b, c, d] = teams;
    let w = s.week(division, 1, "regular").await;
    for (x, y) in [(a, b), (b, c), (c, a)] {
        s.played_match(division, w, x, y, "regular", "AAABBA", None).await;
    }
    for x in [a, b, c] {
        s.played_match(division, w, x, d, "regular", "AAAA", None).await;
    }
    World { s, season, division, teams }
}

async fn tie_events(s: &Seed) -> Vec<serde_json::Value> {
    s.events().await.into_iter().filter(|(k, _)| k == TIE_DETECTED).map(|(_, p)| p).collect()
}

/// Ordre du classement : (season_team, points, différence de manches).
async fn table(w: &World) -> Vec<(Uuid, i32, i32)> {
    let st = division_standings(&w.s.db, w.division).await.unwrap().unwrap();
    st.rows.iter().map(|l| (l.row.team_id, l.row.points, l.row.game_diff)).collect()
}

#[sqlx::test]
async fn egalite_circulaire_detectee_et_signalee_une_fois(db: PgPool) {
    let w = world(db).await;
    let [a, b, c, d] = w.teams;
    let r = season_closing_report(&w.s.db, w.season).await.unwrap();
    let div = &r.divisions[0];
    assert!(div.pending.is_empty());
    assert_eq!(div.ties.len(), 1);
    let mut group: Vec<Uuid> = div.ties[0].iter().map(|l| l.row.team_id).collect();
    group.sort();
    let mut expected = vec![a, b, c];
    expected.sort();
    assert_eq!(group, expected);
    assert!(!div.ties[0].iter().any(|l| l.row.team_id == d));

    let events = tie_events(&w.s).await;
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["division_id"], w.division.to_string());
    assert_eq!(events[0]["season_id"], w.season.to_string());
    assert_eq!(events[0]["team_ids"], serde_json::json!(expected.iter().map(Uuid::to_string).collect::<Vec<_>>()));

    season_closing_report(&w.s.db, w.season).await.unwrap();
    assert_eq!(tie_events(&w.s).await.len(), 1, "pas de réémission");
}

#[sqlx::test]
async fn pas_d_alerte_tant_qu_un_match_est_en_attente(db: PgPool) {
    let w = world(db).await;
    let [a, b, ..] = w.teams;
    let week = w.s.week(w.division, 2, "catchup").await;
    sqlx::query(
        "insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id)
         values ($1, $2, $3, $3, $4, $5)",
    )
    .bind(w.s.org)
    .bind(w.division)
    .bind(week)
    .bind(a)
    .bind(b)
    .execute(&w.s.db)
    .await
    .unwrap();
    let r = season_closing_report(&w.s.db, w.season).await.unwrap();
    assert_eq!(r.divisions[0].pending.len(), 1);
    assert_eq!(r.divisions[0].pending[0].label(), "A – B (semaine 2)");
    assert!(tie_events(&w.s).await.is_empty());

    match finish_season(&w.s.db, w.season, at("2027-03-01T00:00:00Z")).await {
        Err(Error::SeasonNotFinished(list)) => assert_eq!(list, ["A – B (semaine 2)"]),
        other => panic!("{other:?}"),
    }
    assert_eq!(w.s.count("select count(*) from seasons where status = 'running'").await, 1);
}

#[sqlx::test]
async fn departage_change_l_ordre_sans_changer_points_ni_manches(db: PgPool) {
    let w = world(db).await;
    let [a, b, c, d] = w.teams;
    let staff = w.s.user("staff").await;
    let before = table(&w).await;

    assert!(matches!(create_tiebreak_matches(&w.s.db, w.division, &[(a, d)], "2027-02-01", staff).await, Err(Error::NotTied)));
    assert!(matches!(
        create_tiebreak_matches(&w.s.db, w.division, &[(a, b)], "2027-02-02", staff).await,
        Err(Error::NotAMonday(_))
    ));
    assert!(matches!(
        create_tiebreak_matches(&w.s.db, w.division, &[], "2027-02-01", staff).await,
        Err(Error::InvalidSetting(_))
    ));

    // C bat A et B, B bat A : ordre C, B, A.
    let week = create_tiebreak_matches(&w.s.db, w.division, &[(c, a), (c, b), (b, a)], "2027-02-01", staff).await.unwrap();
    let (index, kind, starts): (i32, String, String) =
        sqlx::query_as("select index, kind::text, (starts_at at time zone 'Europe/Paris')::text from weeks where id = $1")
            .bind(week)
            .fetch_one(&w.s.db)
            .await
            .unwrap();
    assert_eq!((index, kind.as_str(), starts.as_str()), (2, "tiebreak", "2027-02-01 00:00:00"));
    assert_eq!(w.s.count("select count(*) from matches where kind = 'tiebreak' and status = 'unscheduled'").await, 3);

    // Pendant le départage, la saison ne peut pas être close.
    assert!(matches!(finish_season(&w.s.db, w.season, at("2027-03-01T00:00:00Z")).await, Err(Error::SeasonNotFinished(_))));

    let ids: Vec<Uuid> =
        sqlx::query_scalar("select id from matches where week_id = $1").bind(week).fetch_all(&w.s.db).await.unwrap();
    for m in ids {
        sqlx::query("update matches set status = 'validated' where id = $1").bind(m).execute(&w.s.db).await.unwrap();
        for n in 1..=4 {
            w.s.game(m, n, "SZ", "scorch-gorge", "A").await;
        }
    }
    let after = table(&w).await;
    assert_eq!(after.iter().map(|r| r.0).collect::<Vec<_>>(), [c, b, a, d]);
    let mut sorted_before = before.clone();
    sorted_before.sort();
    let mut sorted_after = after.clone();
    sorted_after.sort();
    assert_eq!(sorted_before, sorted_after, "points et manches inchangés");
    assert!(season_closing_report(&w.s.db, w.season).await.unwrap().divisions[0].ties.is_empty());

    let done = finish_season(&w.s.db, w.season, at("2027-03-01T00:00:00Z")).await.unwrap();
    assert_eq!(done.status, SeasonStatus::Finished);
    assert!(matches!(
        create_tiebreak_matches(&w.s.db, w.division, &[(a, b)], "2027-02-08", staff).await,
        Err(Error::SeasonNotEditable(SeasonStatus::Finished))
    ));
}

#[sqlx::test]
async fn cloture_acceptee_avec_une_egalite_restante(db: PgPool) {
    let w = world(db).await;
    let done = finish_season(&w.s.db, w.season, at("2027-03-01T00:00:00Z")).await.unwrap();
    assert_eq!(done.status, SeasonStatus::Finished);
    assert!(matches!(finish_season(&w.s.db, w.season, at("2027-03-01T00:00:00Z")).await, Err(Error::InvalidTransition(_))));
    // Saison terminée : le rapport reste consultable et n'alerte plus.
    let r = season_closing_report(&w.s.db, w.season).await.unwrap();
    assert_eq!(r.divisions[0].ties.len(), 1);
    assert!(tie_events(&w.s).await.is_empty());
}

#[sqlx::test]
async fn double_envoi_du_departage_sans_doublon(db: PgPool) {
    let w = world(db).await;
    let [a, b, c, _] = w.teams;
    let staff = w.s.user("staff").await;
    // (a, b) et (b, a) dans le même envoi : un seul match.
    let pairs = [(a, b), (b, a), (b, c)];
    create_tiebreak_matches(&w.s.db, w.division, &pairs, "2027-02-01", staff).await.unwrap();
    assert!(matches!(
        create_tiebreak_matches(&w.s.db, w.division, &pairs, "2027-02-01", staff).await,
        Err(Error::TiebreakExists)
    ));
    assert_eq!(w.s.count("select count(*) from weeks where kind = 'tiebreak'").await, 1);
    assert_eq!(w.s.count("select count(*) from matches where kind = 'tiebreak'").await, 2);
    // Une paire nouvelle parmi des existantes : seule elle est créée.
    create_tiebreak_matches(&w.s.db, w.division, &[(b, a), (c, a)], "2027-02-08", staff).await.unwrap();
    assert_eq!(w.s.count("select count(*) from matches where kind = 'tiebreak'").await, 3);
    assert_eq!(w.s.count("select count(*) from weeks where kind = 'tiebreak'").await, 2);
}

/// Échéance de semaine sur un départage non joué : ni report vers un rattrapage (passé ou absent) ni forfait,
/// le match reste au staff (écran de clôture).
#[sqlx::test]
async fn echeance_ignore_les_departages(db: PgPool) {
    use splat_db::postponements::{apply_deadline, matches_past_deadline};
    let w = world(db).await;
    let [a, b, ..] = w.teams;
    let staff = w.s.user("staff").await;
    w.s.week(w.division, 5, "catchup").await;
    create_tiebreak_matches(&w.s.db, w.division, &[(a, b)], "2027-02-01", staff).await.unwrap();
    let m: Uuid = sqlx::query_scalar("select id from matches where kind = 'tiebreak'").fetch_one(&w.s.db).await.unwrap();
    // Les deux équipes au-delà du quota de reports : sans exclusion, ce serait une décision staff ou un forfait.
    for t in [a, b] {
        for _ in 0..2 {
            sqlx::query(
                "insert into postponements (organization_id, match_id, season_team_id, status) values ($1, $2, $3, 'approved')",
            )
            .bind(w.s.org)
            .bind(m)
            .bind(t)
            .execute(&w.s.db)
            .await
            .unwrap();
        }
    }
    let late = at("2027-02-20T00:00:00Z");
    assert!(!matches_past_deadline(&w.s.db, late).await.unwrap().contains(&m));
    assert_eq!(apply_deadline(&w.s.db, m, late).await.unwrap(), None);
    let (status, kind): (String, String) =
        sqlx::query_as("select m.status::text, w.kind::text from matches m join weeks w on w.id = m.week_id where m.id = $1")
            .bind(m)
            .fetch_one(&w.s.db)
            .await
            .unwrap();
    assert_eq!((status.as_str(), kind.as_str()), ("unscheduled", "tiebreak"));
    assert!(w.s.events().await.iter().all(|(k, _)| k != "match.staff_decision" && k != "match.result_final"));
}
