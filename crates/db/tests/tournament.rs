//! Tournois (#266) : création, têtes de série, démarrage, déroulement à un nombre quelconque d'équipes, isolation des saisons.
mod common;

use common::{Seed, at};
use splat_core::Side;
use splat_core::playoffs::{PickbanFrom, PlayoffConfig, PlayoffFormat};
use splat_db::admin::{create_division, create_season, delete_division, set_season_status};
use splat_db::closing::{finish_season, season_closing_report};
use splat_db::notices::match_notice;
use splat_db::placement::placement_board;
use splat_db::playoffs::{advance_playoffs, bracket_state, set_division_playoffs};
use splat_db::preseason::{PreseasonConfig, set_preseason_config};
use splat_db::public::{home_summary, team_page};
use splat_db::scores::{Outcome, auto_validate_scores, mark_awaiting_validation, staff_set_result};
use splat_db::season::generate_division_schedule;
use splat_db::seeding::first_seeding;
use splat_db::standings::division_standings;
use splat_db::teams::{create_invite, my_teams, register_team_for_season};
use splat_db::tournament::*;
use splat_db::week_config::{validate_week_config, week_config};
use splat_db::week_start::weeks_to_announce;
use splat_db::{Error, SeasonKind, SeasonStatus};
use sqlx::PgPool;
use uuid::Uuid;

const NOW: &str = "2027-02-24T12:00:00Z";
const MONDAY: &str = "2027-03-01";
/// Samedi 6 mars 2027 à 14:00, à Paris.
const START: &str = "2027-03-06T13:00:00Z";

/// Tournoi en inscription, avec ses équipes T1…Tn de 4 joueurs. Renvoie (tournoi, inscriptions).
async fn registered(s: &Seed, n: usize) -> (Uuid, Vec<Uuid>) {
    let t = create_tournament(&s.db, s.league, "Coupe", at(START)).await.unwrap();
    assert_eq!((t.kind, t.status), (SeasonKind::Tournament, SeasonStatus::Draft));
    set_season_status(&s.db, t.id, SeasonStatus::Registration).await.unwrap();
    let mut st = vec![];
    for i in 1..=n {
        st.push(s.team_with_players(t.id, &format!("T{i}"), None, 4).await.0);
    }
    (t.id, st)
}

fn settings(format: PlayoffFormat) -> TournamentSettings {
    TournamentSettings { starts_at: at(START), format, pickban_from: None }
}

async fn division(s: &Seed, tournament: Uuid) -> Uuid {
    sqlx::query_scalar("select id from divisions where season_id = $1").bind(tournament).fetch_one(&s.db).await.unwrap()
}

async fn setup(s: &Seed, tournament: Uuid) -> TournamentSetup {
    tournament_setup(&s.db, tournament, at(NOW)).await.unwrap().expect("pas démarré")
}

fn names(setup: &TournamentSetup) -> Vec<&str> {
    setup.teams.iter().map(|t| t.name.as_str()).collect()
}

/// Nombres pairs et impairs, tous les formats : du démarrage à la clôture, la mieux classée gagnant toujours.
#[sqlx::test]
async fn deroulement_complet(db: PgPool) {
    let s = Seed::new(db).await;
    let staff = s.user("staff").await;
    let (t, st) = registered(&s, 9).await;
    let div = division(&s, t).await;
    for (n, format) in [
        (3, PlayoffFormat::SingleThirdPlace),
        (5, PlayoffFormat::Single),
        (5, PlayoffFormat::Double),
        (7, PlayoffFormat::SingleThirdPlace),
        (8, PlayoffFormat::Double),
        (9, PlayoffFormat::Double),
    ] {
        // Les équipes au-delà de N n'ont plus assez de joueurs : elles ne participent pas.
        sqlx::query("update roster_entries set left_at = case when season_team_id = any($1) then null else now() end where season_id = $2")
            .bind(&st[..n])
            .bind(t)
            .execute(&s.db)
            .await
            .unwrap();
        save_tournament_setup(&s.db, t, settings(format), &st).await.unwrap();
        let plan = setup(&s, t).await;
        assert_eq!((plan.eligible().count(), plan.exempt), (n, n.next_power_of_two() - n));
        let (weeks, _) = start_tournament(&s.db, t, at(NOW)).await.unwrap();
        assert_eq!(plan.rounds, Some(weeks as i32));
        assert!(tournament_setup(&s.db, t, at(NOW)).await.unwrap().is_none());
        assert!(matches!(start_tournament(&s.db, t, at(NOW)).await, Err(Error::SeasonNotEditable(SeasonStatus::Running))));
        assert!(matches!(finish_season(&s.db, t, at(NOW)).await, Err(Error::SeasonNotFinished(_))));
        assert_eq!(s.count("select count(distinct starts_at) from weeks").await, 1, "les tours s'enchaînent");
        assert_eq!(s.count("select count(*) from week_games").await, weeks as i64 * 7, "cartes tirées pour chaque tour");
        loop {
            let open: Vec<(Uuid, Uuid, Uuid)> = sqlx::query_as(
                "select id, team_a_id, team_b_id from matches where status = 'scheduled' and scheduled_at = '2027-03-06T13:00:00Z' order by playoff_round, playoff_position",
            )
            .fetch_all(&s.db)
            .await
            .unwrap();
            if open.is_empty() {
                break;
            }
            for (m, a, b) in open {
                let rank = |id| st.iter().position(|x| *x == id).unwrap();
                let loser = if rank(a) < rank(b) { Side::B } else { Side::A };
                staff_set_result(&s.db, m, staff, Outcome::Forfeit(loser), None, at(NOW)).await.unwrap();
                advance_playoffs(&s.db, div).await.unwrap();
            }
        }
        let state = bracket_state(&s.db, div).await.unwrap().unwrap();
        assert_eq!(state.config, PlayoffConfig { teams: n, format });
        assert!(state.match_ids.iter().all(Option::is_some) && state.bracket.rounds() as usize == weeks);
        let table = division_standings(&s.db, div).await.unwrap().unwrap();
        let ranks: Vec<(usize, String)> = table.rows.iter().map(|l| (l.row.rank, l.team_name.clone())).collect();
        assert_eq!(ranks, (1..=n).map(|i| (i, format!("T{i}"))).collect::<Vec<_>>(), "{n} {format:?}");
        let r = &table.rows[0].row;
        assert!(r.losses == 0 && r.wins > 0 && r.wins == r.played, "le bilan compte les matchs du tournoi");
        let report = season_closing_report(&s.db, t).await.unwrap();
        assert!(report.divisions[0].ties.is_empty() && !report.divisions[0].playoffs_not_started);
        // Remise à zéro pour le cas suivant.
        for sql in [
            "delete from matches",
            "delete from weeks",
            "update divisions set playoff_teams = null",
            "update seasons set status = 'registration'",
        ] {
            sqlx::query(sql).execute(&s.db).await.unwrap();
        }
    }
    start_tournament(&s.db, t, at(NOW)).await.unwrap();
    sqlx::query("delete from matches").execute(&s.db).await.unwrap();
    assert!(!s.events().await.iter().any(|e| e.0 == "season.tie_detected"));
}

#[sqlx::test]
async fn tetes_de_serie(db: PgPool) {
    let s = Seed::new(db).await;
    // Dernière saison : B 1re de D1, C 1re de D2. Un tournoi terminé plus récent ne compte pas.
    let old = s.season("S1", "finished", "2026-09-07").await;
    let (d1, d2) = (s.division(old, 1).await, s.division(old, 2).await);
    let (b, c) = (s.team("B").await, s.team("C").await);
    s.season_team(old, b, Some(d1)).await;
    s.season_team(old, c, Some(d2)).await;
    let cup = create_tournament(&s.db, s.league, "Vieille coupe", at("2026-12-07T13:00:00Z")).await.unwrap().id;
    s.set_status(cup, "finished").await;
    s.season_team(cup, c, Some(division(&s, cup).await)).await;

    let (t, st) = registered(&s, 2).await;
    let (cc, bb) = (s.season_team(t, c, None).await, s.season_team(t, b, None).await);
    let plan = setup(&s, t).await;
    assert_eq!(names(&plan), ["B", "C", "T1", "T2"]);
    assert_eq!((plan.eligible().count(), plan.rounds.is_none(), plan.format), (2, true, PlayoffFormat::Double));
    assert!(matches!(start_tournament(&s.db, t, at(NOW)).await, Err(Error::TournamentSize(2))));

    save_tournament_setup(&s.db, t, settings(PlayoffFormat::Single), &[st[1], cc, st[0]]).await.unwrap();
    let plan = setup(&s, t).await;
    assert_eq!((names(&plan), plan.format), (vec!["T2", "C", "T1", "B"], PlayoffFormat::Single));
    assert!(save_tournament_setup(&s.db, t, settings(PlayoffFormat::Single), &[bb, bb]).await.is_err());
    let unknown = save_tournament_setup(&s.db, t, settings(PlayoffFormat::Single), &[Uuid::nil()]).await;
    assert!(matches!(unknown, Err(Error::UnknownSeasonTeam(_))));

    // La saison suivante part de la dernière saison, pas de la coupe.
    let next = s.season("S2", "registration", "2027-06-07").await;
    s.season_team(next, c, None).await;
    let seeding = first_seeding(&s.db, next).await.unwrap();
    assert_eq!(seeding.order[0].previous.as_ref().unwrap().division_name, "D2");
    let board = placement_board(&s.db, next).await.unwrap();
    assert_eq!(board.unplaced[0].previous_division.as_ref().unwrap().division_name, "D2");
}

/// Fils ouverts une heure avant le début, puis dès qu'un match se crée ; score validé d'office après 5 minutes.
#[sqlx::test]
async fn joue_en_une_journee(db: PgPool) {
    let s = Seed::new(db).await;
    let (t, st) = registered(&s, 4).await;
    let day: String = sqlx::query_scalar("select first_monday::text from seasons").fetch_one(&s.db).await.unwrap();
    assert_eq!(day, "2027-03-06");
    let captain: Uuid = sqlx::query_scalar("select user_id from roster_entries where season_team_id = $1 and is_captain")
        .bind(st[0])
        .fetch_one(&s.db)
        .await
        .unwrap();
    create_invite(&s.db, st[0], captain, at(NOW)).await.expect("inscriptions possibles hors lundi");
    // Heure passée : début au démarrage.
    let late = tournament_setup(&s.db, t, at("2027-03-06T15:00:00Z")).await.unwrap().unwrap();
    assert_eq!(late.starts_at, at("2027-03-06T15:00:00Z"));
    save_tournament_setup(&s.db, t, settings(PlayoffFormat::Single), &st).await.unwrap();
    start_tournament(&s.db, t, at(NOW)).await.unwrap();

    let due = |now: &'static str| {
        let db = s.db.clone();
        async move { weeks_to_announce(&db, at(now)).await.unwrap().iter().map(|w| (w.index, w.tournament)).collect::<Vec<_>>() }
    };
    assert_eq!(due("2027-03-06T11:59:00Z").await, []);
    assert_eq!(due("2027-03-06T12:00:00Z").await, [(1, true)], "la finale, sans match, n'est pas annoncée");
    let semis: Vec<Uuid> = sqlx::query_scalar("select id from matches order by playoff_position").fetch_all(&s.db).await.unwrap();
    let mut conn = s.db.acquire().await.unwrap();
    mark_awaiting_validation(&mut conn, semis[0], captain, at("2027-03-06T13:40:00Z")).await.unwrap();
    drop(conn);
    for n in 1..=4 {
        s.game(semis[0], n, "SZ", "scorch-gorge", "A").await;
    }
    assert!(auto_validate_scores(&s.db, at("2027-03-06T13:44:00Z")).await.unwrap().is_empty());
    assert_eq!(auto_validate_scores(&s.db, at("2027-03-06T13:45:00Z")).await.unwrap(), [semis[0]]);
    let staff = s.user("staff").await;
    staff_set_result(&s.db, semis[1], staff, Outcome::Forfeit(Side::B), None, at(NOW)).await.unwrap();
    assert_eq!(advance_playoffs(&s.db, division(&s, t).await).await.unwrap(), 1);
    assert_eq!(due("2027-03-06T14:00:00Z").await, [(1, true), (2, true)], "finale annoncée aussitôt créée");
    assert!(match_notice(&s.db, semis[0]).await.unwrap().unwrap().tournament);
}

#[sqlx::test]
async fn reserve_aux_saisons(db: PgPool) {
    let s = Seed::new(db).await;
    let (t, _) = registered(&s, 4).await;
    let div = division(&s, t).await;
    let no = |r: Result<(), Error>| assert!(matches!(r, Err(Error::NotForTournament)), "{r:?}");
    no(create_division(&s.db, t, "D2", 2).await.map(drop));
    no(delete_division(&s.db, div).await);
    no(generate_division_schedule(&s.db, div).await.map(drop));
    no(set_season_status(&s.db, t, SeasonStatus::Running).await.map(drop));
    no(set_division_playoffs(&s.db, div, Some(PlayoffConfig { teams: 4, format: PlayoffFormat::Single })).await);
    let config = PreseasonConfig { rounds: 2, first_monday: "2027-02-01".into(), min_matches: None };
    no(set_preseason_config(&s.db, t, Some(&config), false, at(NOW)).await);
    let season = create_season(&s.db, s.league, "S1", MONDAY, 1, None).await.unwrap();
    assert!(matches!(start_tournament(&s.db, season.id, at(NOW)).await, Err(Error::SeasonNotFound)));
}

/// Une équipe engagée dans la saison en cours s'inscrit aussi à un tournoi ; la saison reste celle de l'accueil.
#[sqlx::test]
async fn pendant_une_saison(db: PgPool) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "running", "2027-01-04").await;
    let div = s.division(season, 1).await;
    let (st, players) = s.team_with_players(season, "Alpha", Some(div), 4).await;
    let team: Uuid =
        sqlx::query_scalar("select team_id from season_teams where id = $1").bind(st).fetch_one(&s.db).await.unwrap();
    let offers = || async { my_teams(&s.db, players[0], s.org).await.unwrap().1.len() };
    assert_eq!(offers().await, 0);
    let next = s.season("S2", "registration", "2027-06-07").await;
    assert_eq!(offers().await, 0, "pas d'inscription à la saison suivante pendant celle-ci");
    s.set_status(next, "draft").await;

    let (t, _) = registered(&s, 3).await;
    assert_eq!(offers().await, 1);
    let r = register_team_for_season(&s.db, team, t, players[0], true, None, at(NOW)).await.unwrap();
    assert_eq!((r.skipped.len(), offers().await), (0, 0), "roster repris, plus rien à proposer");

    let home = home_summary(&s.db, s.org, at(NOW)).await.unwrap();
    assert_eq!((home.running.unwrap().name.as_str(), home.registration.is_none()), ("S1", true));
    assert_eq!((home.tournaments[0].name.as_str(), home.tournaments[0].teams), ("Coupe", 4));
    start_tournament(&s.db, t, at(NOW)).await.unwrap();
    assert_eq!(home_summary(&s.db, s.org, at(NOW)).await.unwrap().running.unwrap().name, "S1");
    let page = team_page(&s.db, team).await.unwrap().unwrap();
    assert_eq!(page.seasons.iter().map(|x| x.season.kind).collect::<Vec<_>>(), [SeasonKind::Tournament, SeasonKind::Season]);
}

/// Les matchs d'un tour se créent ensemble, une fois tous ceux du précédent joués ; pick/ban à partir de la phase choisie.
#[sqlx::test]
async fn un_tour_attend_la_fin_du_precedent(db: PgPool) {
    let s = Seed::new(db).await;
    let staff = s.user("staff").await;
    let (t, st) = registered(&s, 6).await;
    let div = division(&s, t).await;
    let choice = TournamentSettings { pickban_from: Some(PickbanFrom::Semis), ..settings(PlayoffFormat::Single) };
    save_tournament_setup(&s.db, t, choice, &st).await.unwrap();
    assert_eq!(setup(&s, t).await.pickban_title().as_deref(), Some("Demi-finales"));
    assert_eq!(start_tournament(&s.db, t, at(NOW)).await.unwrap(), (3, 2));
    let modes: Vec<String> =
        sqlx::query_scalar("select map_mode::text from weeks order by index").fetch_all(&s.db).await.unwrap();
    assert_eq!(modes, ["imposed", "pickban", "pickban"]);
    for week in sqlx::query_scalar::<_, Uuid>("select id from weeks").fetch_all(&s.db).await.unwrap() {
        validate_week_config(&week_config(&s.db, week).await.unwrap().unwrap()).unwrap();
    }

    let progress = || async { bracket_state(&s.db, div).await.unwrap().unwrap().progress() };
    let first: Vec<Uuid> = sqlx::query_scalar("select id from matches order by playoff_position").fetch_all(&s.db).await.unwrap();
    staff_set_result(&s.db, first[0], staff, Outcome::Forfeit(Side::B), None, at(NOW)).await.unwrap();
    // T1 connaît déjà son adversaire, mais l'autre match du premier tour se joue encore.
    assert_eq!((advance_playoffs(&s.db, div).await.unwrap(), progress().await), (0, Some((1, 1, 2))));
    staff_set_result(&s.db, first[1], staff, Outcome::Forfeit(Side::B), None, at(NOW)).await.unwrap();
    assert_eq!((advance_playoffs(&s.db, div).await.unwrap(), progress().await), (2, Some((2, 0, 2))), "les deux demi-finales");
}

/// Le roster et les capitaines d'un tournoi lui sont propres : l'inscription à la saison suivante repart de la saison.
#[sqlx::test]
async fn reinscription_a_une_saison_apres_un_tournoi(db: PgPool) {
    let s = Seed::new(db).await;
    let s1 = s.season("S1", "finished", "2026-09-07").await;
    let (st, players) = s.team_with_players(s1, "Alpha", None, 6).await;
    let team: Uuid =
        sqlx::query_scalar("select team_id from season_teams where id = $1").bind(st).fetch_one(&s.db).await.unwrap();
    sqlx::query("update roster_entries set is_captain = true where user_id = $1").bind(players[1]).execute(&s.db).await.unwrap();
    let (t, _) = registered(&s, 0).await;
    register_team_for_season(&s.db, team, t, players[0], false, None, at(NOW)).await.unwrap();
    let s2 = s.season("S2", "registration", "2027-06-07").await;
    let offered = my_teams(&s.db, players[1], s.org).await.unwrap().1;
    assert_eq!(offered.iter().map(|o| o.last_season_id).collect::<Vec<_>>(), [s1], "capitaine de S1, absent du tournoi");
    let r = register_team_for_season(&s.db, team, s2, players[1], true, None, at(NOW)).await.unwrap();
    let size: i64 = sqlx::query_scalar("select count(*) from roster_entries where season_team_id = $1")
        .bind(r.season_team_id)
        .fetch_one(&s.db)
        .await
        .unwrap();
    assert_eq!(size, 6);
}

/// Un tour ouvert plus de 7 jours après le début se joue et s'annonce normalement.
#[sqlx::test]
async fn tournoi_etale_sur_plus_d_une_semaine(db: PgPool) {
    let s = Seed::new(db).await;
    let staff = s.user("staff").await;
    let (t, st) = registered(&s, 4).await;
    save_tournament_setup(&s.db, t, settings(PlayoffFormat::Single), &st).await.unwrap();
    start_tournament(&s.db, t, at(NOW)).await.unwrap();
    sqlx::query("update weeks set starts_at = now() - interval '8 days', ends_at = now() - interval '1 day'")
        .execute(&s.db)
        .await
        .unwrap();
    for m in sqlx::query_scalar::<_, Uuid>("select id from matches").fetch_all(&s.db).await.unwrap() {
        staff_set_result(&s.db, m, staff, Outcome::Forfeit(Side::B), None, at(NOW)).await.unwrap();
    }
    assert_eq!(advance_playoffs(&s.db, division(&s, t).await).await.unwrap(), 1);
    let now = jiff::Timestamp::now();
    assert!(splat_db::postponements::matches_past_deadline(&s.db, now).await.unwrap().is_empty());
    assert!(weeks_to_announce(&s.db, now).await.unwrap().iter().any(|w| w.index == 2), "la finale est annoncée");
}

/// « Repasser en brouillon » pendant le démarrage attend sa fin, puis est refusé.
#[sqlx::test]
async fn brouillon_pendant_le_demarrage(db: PgPool) {
    let s = Seed::new(db).await;
    let (t, _) = registered(&s, 4).await;
    let mut starting = s.db.begin().await.unwrap();
    sqlx::query("select id from seasons where id = $1 for no key update").bind(t).execute(&mut *starting).await.unwrap();
    let db = s.db.clone();
    let draft = tokio::spawn(async move { set_season_status(&db, t, SeasonStatus::Draft).await });
    while s.count("select count(*) from pg_stat_activity where datname = current_database() and wait_event_type = 'Lock'").await
        == 0
    {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    sqlx::query("update seasons set status = 'running' where id = $1").bind(t).execute(&mut *starting).await.unwrap();
    starting.commit().await.unwrap();
    assert!(matches!(draft.await.unwrap(), Err(Error::InvalidTransition(_))));
}
