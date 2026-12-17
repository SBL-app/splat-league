mod common;

use common::{Seed, at};
use splat_core::roster::RosterPhase;
use splat_db::placement::{assign_season_teams, placement_board};
use splat_db::players::*;
use splat_db::teams::*;
use splat_db::{Error, SeasonStatus};
use sqlx::PgPool;

#[sqlx::test]
async fn pseudo_en_jeu(db: PgPool) {
    let s = Seed::new(db).await;
    let u = s.user_without_name("alice").await;
    let (t1, t2) = (at("2027-01-01T10:00:00Z"), at("2027-02-01T10:00:00Z"));
    let mut conn = s.db.acquire().await.unwrap();
    assert_eq!(current_in_game_name(&mut conn, u, t1).await.unwrap(), None);
    assert!(declare_in_game_name(&s.db, u, " Ink#1234 ", t1).await.unwrap());
    assert!(!declare_in_game_name(&s.db, u, "  Ink#1234", t2).await.unwrap(), "identique : pas de nouvelle ligne");
    assert!(declare_in_game_name(&s.db, u, "Octo#9999", t2).await.unwrap());
    let history: Vec<_> =
        in_game_name_history(&s.db, u).await.unwrap().into_iter().map(|h| (h.name, h.valid_from.to_jiff())).collect();
    assert_eq!(history, [("Octo#9999".to_string(), t2), ("Ink#1234".to_string(), t1)]);
    assert_eq!(current_in_game_name(&mut conn, u, at("2027-01-15T00:00:00Z")).await.unwrap().as_deref(), Some("Ink#1234"));
    assert_eq!(current_in_game_name(&mut conn, u, at("2026-12-31T00:00:00Z")).await.unwrap(), None);
    assert!(matches!(declare_in_game_name(&s.db, u, "nope", t1).await, Err(Error::InvalidInGameName(_))));
    assert!(matches!(declare_in_game_name(&s.db, uuid::Uuid::nil(), "Ink#1234", t1).await, Err(Error::PlayerNotFound)));
    let profile = player_profile(&s.db, u).await.unwrap();
    assert_eq!(
        (profile.discord_username.as_str(), profile.in_game_name.as_deref(), profile.history.len()),
        ("alice", Some("Octo#9999"), 2)
    );
}

#[test]
fn phase_de_roster() {
    let start = at("2027-01-04T00:00:00Z");
    assert_eq!(roster_phase(SeasonStatus::Registration, start, start), Some(RosterPhase::Building));
    assert_eq!(roster_phase(SeasonStatus::Running, start, at("2027-01-03T23:59:59Z")), Some(RosterPhase::Locked));
    assert_eq!(roster_phase(SeasonStatus::Running, start, start), Some(RosterPhase::InSeason));
    assert_eq!(roster_phase(SeasonStatus::Draft, start, start), None);
    assert_eq!(roster_phase(SeasonStatus::Finished, start, start), None);
}

#[sqlx::test]
async fn creation_d_equipe(db: PgPool) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "registration", "2027-01-04").await;
    let now = at("2026-12-20T00:00:00Z");
    let cap = s.user("cap").await;
    let created = create_team_for_season(&s.db, season, "  Les Calmars ", cap, now).await.unwrap();
    let roster = team_roster(&s.db, created.season_team_id).await.unwrap();
    assert_eq!(roster.team_name, "Les Calmars");
    assert!(roster.division.is_none());
    assert_eq!(roster.members.len(), 1);
    assert!(roster.members[0].is_captain);
    assert_eq!(roster.members[0].in_game_name.as_deref(), Some("cap#0001"));

    let other = s.user("other").await;
    assert!(matches!(create_team_for_season(&s.db, season, "les calmars", other, now).await, Err(Error::TeamNameTaken(_))));
    assert!(matches!(create_team_for_season(&s.db, season, "X", other, now).await, Err(Error::InvalidTeamName)));
    let nameless = s.user_without_name("nameless").await;
    assert!(matches!(create_team_for_season(&s.db, season, "Sans pseudo", nameless, now).await, Err(Error::MissingInGameName)));
    assert!(matches!(create_team_for_season(&s.db, season, "Encore", cap, now).await, Err(Error::AlreadyInTeam)));
    s.set_status(season, "running").await;
    assert!(matches!(create_team_for_season(&s.db, season, "Tard", other, now).await, Err(Error::RegistrationClosed)));
}

#[sqlx::test]
async fn reinscription_et_capitaines(db: PgPool) {
    let s = Seed::new(db).await;
    let old = s.season("S1", "finished", "2026-01-05").await;
    let (old_st, players) = s.team_with_players(old, "A", None, 8).await;
    let team: uuid::Uuid =
        sqlx::query_scalar("select team_id from season_teams where id = $1").bind(old_st).fetch_one(&s.db).await.unwrap();
    // Un joueur sans pseudo, un déjà engagé ailleurs.
    sqlx::query("delete from in_game_names where user_id = $1").bind(players[1]).execute(&s.db).await.unwrap();
    let new = s.season("S2", "registration", "2027-01-04").await;
    let (_, _) = s.team_with_players(new, "B", None, 0).await;
    let b_st: uuid::Uuid =
        sqlx::query_scalar("select id from season_teams where season_id = $1").bind(new).fetch_one(&s.db).await.unwrap();
    s.roster(new, b_st, players[2], false).await;

    let now = at("2026-12-20T00:00:00Z");
    assert!(matches!(register_team_for_season(&s.db, team, new, players[3], true, now).await, Err(Error::NotCaptain)));
    let reg = register_team_for_season(&s.db, team, new, players[0], true, now).await.unwrap();
    assert_eq!(reg.skipped, [(players[1], SkipReason::NoInGameName), (players[2], SkipReason::AlreadyInTeam)]);
    assert_eq!(team_roster(&s.db, reg.season_team_id).await.unwrap().members.len(), 6);
    assert!(matches!(register_team_for_season(&s.db, team, new, players[0], false, now).await, Err(Error::AlreadyRegistered)));

    let st = reg.season_team_id;
    assert!(matches!(set_captain(&s.db, st, players[0], false, players[0]).await, Err(Error::LastCaptain)));
    set_captain(&s.db, st, players[3], true, players[0]).await.unwrap();
    set_captain(&s.db, st, players[0], false, players[3]).await.unwrap();
    assert!(matches!(set_captain(&s.db, st, players[4], true, players[0]).await, Err(Error::NotCaptain)));
    assert!(matches!(set_captain(&s.db, st, players[1], true, players[3]).await, Err(Error::NotAMember)));

    let (current, rereg) = my_teams(&s.db, players[3], s.org).await.unwrap();
    assert_eq!(current.len(), 1);
    assert!(current[0].is_captain);
    assert!(rereg.is_empty());
}

#[sqlx::test]
async fn placement(db: PgPool) {
    let s = Seed::new(db).await;
    let prev = s.season("S0", "finished", "2026-01-05").await;
    let prev_div = s.division(prev, 2).await;
    let season = s.season("S1", "draft", "2027-01-04").await;
    let (d1, d2) = (s.division(season, 1).await, s.division(season, 2).await);
    let (a, _) = s.team_with_players(season, "A", None, 4).await;
    let (b, _) = s.team_with_players(season, "B", None, 4).await;
    let (small, _) = s.team_with_players(season, "C", None, 3).await;
    let team_a: uuid::Uuid =
        sqlx::query_scalar("select team_id from season_teams where id = $1").bind(a).fetch_one(&s.db).await.unwrap();
    s.season_team(prev, team_a, Some(prev_div)).await;

    assert!(matches!(assign_season_teams(&s.db, season, &[(a, Some(d1))]).await, Err(Error::SeasonNotEditable(_))));
    s.set_status(season, "registration").await;
    assign_season_teams(&s.db, season, &[(a, Some(d1)), (b, Some(d2)), (b, Some(d1))]).await.unwrap();
    assert!(matches!(assign_season_teams(&s.db, season, &[(small, Some(d1))]).await, Err(Error::RosterTooSmall { size: 3, .. })));
    // Échec atomique : la première affectation n'est pas écrite.
    let other_season = s.season("S9", "draft", "2027-06-07").await;
    let foreign = s.division(other_season, 1).await;
    assert!(matches!(
        assign_season_teams(&s.db, season, &[(a, None), (b, Some(foreign))]).await,
        Err(Error::DivisionMismatch { .. })
    ));

    let board = placement_board(&s.db, season).await.unwrap();
    assert_eq!(board.divisions[0].teams.len(), 2);
    assert_eq!(board.unplaced.len(), 1);
    let row_a = board.divisions[0].teams.iter().find(|t| t.team_name == "A").unwrap();
    assert_eq!(row_a.previous_division.as_ref().map(|p| (p.season_name.as_str(), p.rank)), Some(("S0", 2)));

    splat_db::season::generate_division_schedule(&s.db, d1).await.unwrap();
    assert!(matches!(assign_season_teams(&s.db, season, &[(a, None)]).await, Err(Error::ScheduleExists)));
}
