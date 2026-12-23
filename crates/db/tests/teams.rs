mod common;

use common::{Seed, at};
use splat_core::roster::RosterPhase;
use splat_db::placement::placement_board;
use splat_db::players::*;
use splat_db::second_seeding::validate_second_seeding;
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
    let created = create_team_for_season(&s.db, season, "  Les Calmars ", cap, None, now).await.unwrap();
    let roster = team_roster(&s.db, created.season_team_id).await.unwrap();
    assert_eq!(roster.team_name, "Les Calmars");
    assert!(roster.division.is_none());
    assert_eq!(roster.members.len(), 1);
    assert!(roster.members[0].is_captain);
    assert_eq!(roster.members[0].in_game_name.as_deref(), Some("cap#0001"));

    let other = s.user("other").await;
    assert!(matches!(create_team_for_season(&s.db, season, "les calmars", other, None, now).await, Err(Error::TeamNameTaken(_))));
    assert!(matches!(create_team_for_season(&s.db, season, "X", other, None, now).await, Err(Error::InvalidTeamName)));
    let nameless = s.user_without_name("nameless").await;
    assert!(matches!(
        create_team_for_season(&s.db, season, "Sans pseudo", nameless, None, now).await,
        Err(Error::MissingInGameName)
    ));
    assert!(matches!(create_team_for_season(&s.db, season, "Encore", cap, None, now).await, Err(Error::AlreadyInTeam)));
    s.set_status(season, "running").await;
    assert!(matches!(create_team_for_season(&s.db, season, "Tard", other, None, now).await, Err(Error::RegistrationClosed)));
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
    assert!(matches!(register_team_for_season(&s.db, team, new, players[3], true, None, now).await, Err(Error::NotCaptain)));
    let reg = register_team_for_season(&s.db, team, new, players[0], true, None, now).await.unwrap();
    assert_eq!(reg.skipped, [(players[1], SkipReason::NoInGameName), (players[2], SkipReason::AlreadyInTeam)]);
    assert_eq!(team_roster(&s.db, reg.season_team_id).await.unwrap().members.len(), 6);
    assert!(matches!(
        register_team_for_season(&s.db, team, new, players[0], false, None, now).await,
        Err(Error::AlreadyRegistered)
    ));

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
    s.division(season, 1).await;
    s.division(season, 2).await;
    let (a, _) = s.team_with_players(season, "A", None, 4).await;
    let (b, _) = s.team_with_players(season, "B", None, 4).await;
    s.team_with_players(season, "C", None, 3).await;
    let team_a: uuid::Uuid =
        sqlx::query_scalar("select team_id from season_teams where id = $1").bind(a).fetch_one(&s.db).await.unwrap();
    s.season_team(prev, team_a, Some(prev_div)).await;

    s.set_status(season, "registration").await;
    validate_second_seeding(&s.db, season, &[a, b], &[2], None, jiff::Timestamp::now()).await.unwrap();

    let board = placement_board(&s.db, season).await.unwrap();
    assert_eq!(board.divisions[0].teams.len(), 2);
    assert_eq!(board.unplaced.len(), 1);
    let row_a = board.divisions[0].teams.iter().find(|t| t.team_name == "A").unwrap();
    assert_eq!(row_a.previous_division.as_ref().map(|p| (p.season_name.as_str(), p.rank)), Some(("S0", 2)));
}

/// Équipe avec capitaine `cap` et `extra` membres `m0..` ; renvoie (saison, season_team, capitaine).
async fn team_with(s: &Seed, season: uuid::Uuid, name: &str, extra: usize) -> (uuid::Uuid, uuid::Uuid) {
    let (team, cap) = (s.team(name).await, s.user(&format!("cap-{name}")).await);
    let st = s.season_team(season, team, None).await;
    s.roster(season, st, cap, true).await;
    for i in 0..extra {
        let m = s.user(&format!("m{i}-{name}")).await;
        s.roster(season, st, m, false).await;
    }
    (st, cap)
}

#[sqlx::test]
async fn invitation_acceptee_ou_refusee(db: PgPool) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "registration", "2027-01-04").await;
    let (st, cap) = team_with(&s, season, "A", 0).await;
    let now = at("2026-12-20T00:00:00Z");
    let alice = s.user("alice").await;
    assert!(matches!(create_invite(&s.db, st, alice, now).await, Err(Error::NotCaptain)));
    let (token, expires) = create_invite(&s.db, st, cap, now).await.unwrap();
    assert_eq!((token.len(), expires), (43, at("2026-12-27T00:00:00Z")));
    let (token2, _) = create_invite(&s.db, st, cap, now).await.unwrap();
    assert_ne!(token, token2);
    let info = invite_info(&s.db, &token, now).await.unwrap().unwrap();
    assert_eq!((info.team.as_str(), info.roster_size, info.expired), ("A", 1, false));
    assert!(invite_info(&s.db, "inconnu", now).await.unwrap().is_none());
    assert!(invite_info(&s.db, &token, at("2026-12-28T00:00:00Z")).await.unwrap().unwrap().expired);

    let nameless = s.user_without_name("nameless").await;
    assert!(matches!(accept_invite(&s.db, &token, nameless, now).await, Err(Error::MissingInGameName)));
    assert!(matches!(accept_invite(&s.db, "inconnu", alice, now).await, Err(Error::InvalidInvite)));
    assert!(matches!(accept_invite(&s.db, &token, alice, at("2026-12-28T00:00:00Z")).await, Err(Error::InvalidInvite)));
    accept_invite(&s.db, &token, alice, now).await.unwrap();
    assert_eq!(team_roster(&s.db, st).await.unwrap().members.len(), 2);
    assert!(matches!(accept_invite(&s.db, &token2, alice, now).await, Err(Error::RosterRule(_))), "déjà dans l'équipe");
}

#[sqlx::test]
async fn invitation_roster_plein_et_changement_d_equipe(db: PgPool) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "registration", "2027-01-04").await;
    let (full, full_cap) = team_with(&s, season, "Pleine", 7).await;
    let (a, a_cap) = team_with(&s, season, "A", 0).await;
    let now = at("2026-12-20T00:00:00Z");
    let (t_full, _) = create_invite(&s.db, full, full_cap, now).await.unwrap();
    let (t_a, _) = create_invite(&s.db, a, a_cap, now).await.unwrap();
    let bob = s.user("bob").await;
    accept_invite(&s.db, &t_a, bob, now).await.unwrap();
    assert!(matches!(
        accept_invite(&s.db, &t_full, bob, now).await,
        Err(Error::RosterRule(splat_core::roster::MoveError::RosterFull))
    ));
    let (b, b_cap) = team_with(&s, season, "B", 0).await;
    let (t_b, _) = create_invite(&s.db, b, b_cap, now).await.unwrap();
    accept_invite(&s.db, &t_b, bob, at("2026-12-21T00:00:00Z")).await.unwrap();
    assert_eq!(team_roster(&s.db, a).await.unwrap().members.len(), 1, "ancienne entrée close");
    assert_eq!(team_roster(&s.db, b).await.unwrap().members.len(), 2);
}

#[sqlx::test]
async fn invitation_selon_la_phase(db: PgPool) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "running", "2027-01-04").await;
    let (st, cap) = team_with(&s, season, "A", 0).await;
    let before = at("2026-12-30T00:00:00Z");
    let (token, _) = create_invite(&s.db, st, cap, before).await.unwrap();
    let alice = s.user("alice").await;
    assert!(matches!(accept_invite(&s.db, &token, alice, at("2027-01-05T00:00:00Z")).await, Err(Error::UseRosterMove)));
    assert!(matches!(create_invite(&s.db, st, cap, at("2027-01-05T00:00:00Z")).await, Err(Error::RegistrationClosed)));
    s.set_status(season, "finished").await;
    assert!(matches!(accept_invite(&s.db, &token, alice, before).await, Err(Error::RegistrationClosed)));
}

#[sqlx::test]
async fn departs(db: PgPool) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "registration", "2027-01-04").await;
    let (st, cap) = team_with(&s, season, "A", 2).await;
    let now = at("2026-12-20T00:00:00Z");
    let members = team_roster(&s.db, st).await.unwrap().members;
    let m: Vec<_> = members.iter().filter(|m| !m.is_captain).map(|m| m.user_id).collect();
    let outsider = s.user("out").await;
    assert!(matches!(remove_member(&s.db, st, m[0], m[1], now).await, Err(Error::NotCaptain)));
    assert!(matches!(leave_team(&s.db, st, outsider, now).await, Err(Error::NotAMember)));
    assert!(matches!(leave_team(&s.db, st, cap, now).await, Err(Error::LastCaptain)));
    remove_member(&s.db, st, m[0], cap, now).await.unwrap();
    leave_team(&s.db, st, m[1], now).await.unwrap();
    leave_team(&s.db, st, cap, now).await.unwrap();
    assert!(team_roster(&s.db, st).await.unwrap().members.is_empty(), "l'inscription reste, vide");

    // Phase locked : minimum de 4.
    let season2 = s.season("S2", "running", "2027-06-07").await;
    let (st2, cap2) = team_with(&s, season2, "B", 3).await;
    let m2 = team_roster(&s.db, st2).await.unwrap().members.into_iter().find(|m| !m.is_captain).unwrap().user_id;
    assert!(matches!(leave_team(&s.db, st2, m2, now).await, Err(Error::RosterRule(splat_core::roster::MoveError::RosterMin))));
    assert!(matches!(remove_member(&s.db, st2, m2, cap2, now).await, Err(Error::RosterRule(_))));
    assert!(matches!(leave_team(&s.db, st2, m2, at("2027-06-08T00:00:00Z")).await, Err(Error::UseRosterMove)));
}

#[sqlx::test]
async fn changement_d_equipe_du_dernier_capitaine(db: PgPool) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "registration", "2027-01-04").await;
    let (a, a_cap) = team_with(&s, season, "A", 1).await;
    let (b, b_cap) = team_with(&s, season, "B", 0).await;
    let now = at("2026-12-20T00:00:00Z");
    let (token, _) = create_invite(&s.db, b, b_cap, now).await.unwrap();
    assert!(matches!(accept_invite(&s.db, &token, a_cap, now).await, Err(Error::LastCaptain)));
    assert_eq!(team_roster(&s.db, a).await.unwrap().members.len(), 2, "rien n'a bougé");
}

#[sqlx::test]
async fn changement_d_equipe_verrouille_l_ancienne(db: PgPool) {
    use std::time::Duration;
    let s = Seed::new(db).await;
    let season = s.season("S1", "running", "2027-06-07").await; // locked
    let (a, _) = team_with(&s, season, "A", 4).await; // 5 joueurs
    let (b, b_cap) = team_with(&s, season, "B", 0).await;
    let now = at("2026-12-20T00:00:00Z");
    let (token, _) = create_invite(&s.db, b, b_cap, now).await.unwrap();
    let member = team_roster(&s.db, a).await.unwrap().members.into_iter().find(|m| !m.is_captain).unwrap().user_id;

    // Une transaction concurrente tient l'ancienne équipe : l'acceptation doit attendre.
    let mut tx = s.db.begin().await.unwrap();
    sqlx::query("select id from season_teams where id = $1 for update").bind(a).fetch_all(&mut *tx).await.unwrap();
    let db2 = s.db.clone();
    let task = tokio::spawn(async move { accept_invite(&db2, &token, member, now).await });
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!task.is_finished(), "l'ancienne équipe doit être verrouillée");
    tx.commit().await.unwrap();
    task.await.unwrap().unwrap();
    assert_eq!(team_roster(&s.db, a).await.unwrap().members.len(), 4);
}

/// Deux acceptations concurrentes du même joueur : la perdante reçoit `AlreadyInTeam`, pas `Error::Db`.
#[sqlx::test]
async fn invitation_course_meme_joueur_deux_equipes(db: PgPool) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "registration", "2027-01-04").await;
    let (st_a, _) = team_with(&s, season, "A", 0).await;
    let (st_b, cap_b) = team_with(&s, season, "B", 0).await;
    let now = at("2026-12-20T00:00:00Z");
    let alice = s.user("alice").await;
    let (token_b, _) = create_invite(&s.db, st_b, cap_b, now).await.unwrap();
    // Transaction concurrente non validée : alice rejoint A, invisible pour accept_invite.
    let mut tx = s.db.begin().await.unwrap();
    sqlx::query("insert into roster_entries (organization_id, season_id, season_team_id, user_id, is_captain, joined_at) values ($1, $2, $3, $4, false, $5::timestamptz)")
        .bind(s.org)
        .bind(season)
        .bind(st_a)
        .bind(alice)
        .bind(now.to_string())
        .execute(&mut *tx)
        .await
        .unwrap();
    let db2 = s.db.clone();
    let accept = tokio::spawn(async move { accept_invite(&db2, &token_b, alice, now).await });
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    tx.commit().await.unwrap();
    assert!(matches!(accept.await.unwrap(), Err(Error::AlreadyInTeam)));
}

#[sqlx::test]
async fn reinscription_import_obligatoire(db: PgPool) {
    let s = Seed::new(db).await;
    let old = s.season("S1", "finished", "2026-01-05").await;
    let (old_st, players) = s.team_with_players(old, "A", None, 4).await;
    let team: uuid::Uuid =
        sqlx::query_scalar("select team_id from season_teams where id = $1").bind(old_st).fetch_one(&s.db).await.unwrap();
    let new = s.season("S2", "registration", "2027-01-04").await;
    let now = at("2026-12-20T00:00:00Z");
    sqlx::query("update organizations set import_required = true").execute(&s.db).await.unwrap();
    // Aucun joueur lié : refus, et rien n'est inscrit.
    assert!(matches!(
        register_team_for_season(&s.db, team, new, players[0], true, None, now).await,
        Err(Error::ImportLinkRequired)
    ));
    let n: i64 =
        sqlx::query_scalar("select count(*) from season_teams where season_id = $1").bind(new).fetch_one(&s.db).await.unwrap();
    assert_eq!(n, 0);
    // Un coéquipier repris lié suffit ; sans reprise du roster, le capitaine seul reste refusé.
    splat_db::nintendo::link_nintendo(&s.db, &[3u8; 32], players[2], "jeton").await.unwrap();
    assert!(matches!(
        register_team_for_season(&s.db, team, new, players[0], false, None, now).await,
        Err(Error::ImportLinkRequired)
    ));
    register_team_for_season(&s.db, team, new, players[0], true, None, now).await.unwrap();
}

#[sqlx::test]
async fn creation_import_obligatoire(db: PgPool) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "registration", "2027-01-04").await;
    let now = at("2026-12-20T00:00:00Z");
    let cap = s.user("cap").await;
    sqlx::query("update organizations set import_required = true").execute(&s.db).await.unwrap();
    // Capitaine non lié : refus, rien n'est créé.
    assert!(matches!(create_team_for_season(&s.db, season, "Les Calmars", cap, None, now).await, Err(Error::ImportLinkRequired)));
    let n: i64 = sqlx::query_scalar("select count(*) from teams").fetch_one(&s.db).await.unwrap();
    assert_eq!(n, 0);
    splat_db::nintendo::link_nintendo(&s.db, &[3u8; 32], cap, "jeton").await.unwrap();
    create_team_for_season(&s.db, season, "Les Calmars", cap, None, now).await.unwrap();
}

#[sqlx::test]
async fn depart_avant_saison_du_dernier_joueur_lie(db: PgPool) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "registration", "2027-01-04").await;
    let (st, cap) = team_with(&s, season, "A", 2).await;
    let now = at("2026-12-20T00:00:00Z");
    let m: Vec<_> = team_roster(&s.db, st).await.unwrap().members.iter().filter(|m| !m.is_captain).map(|m| m.user_id).collect();
    sqlx::query("update organizations set import_required = true").execute(&s.db).await.unwrap();
    let key = [3u8; 32];
    splat_db::nintendo::link_nintendo(&s.db, &key, m[0], "t0").await.unwrap();
    splat_db::nintendo::link_nintendo(&s.db, &key, m[1], "t1").await.unwrap();
    // Un joueur lié est retiré, un autre reste : pas d'alerte.
    remove_member(&s.db, st, m[0], cap, now).await.unwrap();
    assert!(s.events().await.is_empty());
    // Le dernier joueur lié s'en va : alerte.
    leave_team(&s.db, st, m[1], now).await.unwrap();
    assert_eq!(s.events().await, [("team.no_nintendo_link".to_string(), serde_json::json!({ "season_team_id": st }))]);
}

/// Saison en inscription avec une pré-saison qui commence le lundi 2027-01-04 (saison régulière juste après).
async fn preseason(s: &Seed, name: &str, weeks: i32, min: Option<i32>) -> uuid::Uuid {
    let season = s.season(name, "registration", "2027-06-07").await;
    sqlx::query("update seasons set preseason_rounds = $2, preseason_first_monday = '2027-01-04', preseason_min_matches = $3 where id = $1")
        .bind(season)
        .bind(weeks)
        .bind(min)
        .execute(&s.db)
        .await
        .unwrap();
    season
}

#[sqlx::test]
async fn fermeture_des_inscriptions_a_la_minute(db: PgPool) {
    let s = Seed::new(db).await;
    // (semaines, minimum, fermeture à Paris) : semaines les 4, 11, 18 et 25 janvier.
    for (i, (weeks, min, closes)) in [
        (3, Some(2), "2027-01-10T23:00:00Z"),
        (4, Some(2), "2027-01-17T23:00:00Z"),
        (4, None, "2027-01-17T23:00:00Z"),
        (4, Some(3), "2027-01-10T23:00:00Z"),
        (4, Some(0), "2027-01-24T23:00:00Z"),
        (4, Some(4), "2027-01-03T23:00:00Z"),
    ]
    .into_iter()
    .enumerate()
    {
        // `preseason_required` reste à faux : la valeur de la colonne ne compte plus.
        let season = preseason(&s, &format!("S{i}"), weeks, min).await;
        let closes = at(closes);
        assert_eq!(registration_closes_at(&s.db, season).await.unwrap(), Some(closes));
        let minute = jiff::SignedDuration::from_mins(1);
        let (early, late) = (s.user(&format!("tot{i}")).await, s.user(&format!("tard{i}")).await);
        let st = create_team_for_season(&s.db, season, &format!("Tôt {i}"), early, None, closes - minute)
            .await
            .unwrap()
            .season_team_id;
        for now in [closes, closes + minute] {
            let r = create_team_for_season(&s.db, season, &format!("Tard {i}"), late, None, now).await;
            assert!(matches!(r, Err(Error::RegistrationClosed)), "{weeks} semaines, minimum {min:?}");
        }
        // Le roster d'une équipe inscrite reste libre.
        let (token, _) = create_invite(&s.db, st, early, closes + minute).await.unwrap();
        accept_invite(&s.db, &token, late, closes + minute).await.unwrap();
    }
    let plain = s.season("Sans pré-saison", "registration", "2027-06-07").await;
    assert_eq!(registration_closes_at(&s.db, plain).await.unwrap(), None);
    let cap = s.user("libre").await;
    create_team_for_season(&s.db, plain, "Libre", cap, None, at("2027-06-06T00:00:00Z")).await.unwrap();
    let r = create_registration_link(&s.db, plain, cap, at("2027-06-06T00:00:00Z")).await;
    assert!(matches!(r, Err(Error::RegistrationStillOpen)));
}

#[sqlx::test]
async fn lien_d_inscription_exceptionnel(db: PgPool) {
    let s = Seed::new(db).await;
    let admin = s.user("admin").await;
    let old = s.season("S0", "finished", "2026-01-05").await;
    let (old_st, players) = s.team_with_players(old, "Ancienne", None, 4).await;
    let team: uuid::Uuid =
        sqlx::query_scalar("select team_id from season_teams where id = $1").bind(old_st).fetch_one(&s.db).await.unwrap();
    let season = preseason(&s, "S1", 4, Some(2)).await;
    let (open, now) = (at("2027-01-17T22:59:00Z"), at("2027-01-18T10:00:00Z"));
    assert!(matches!(create_registration_link(&s.db, season, admin, open).await, Err(Error::RegistrationStillOpen)));
    let r = register_team_for_season(&s.db, team, season, players[0], true, None, now).await;
    assert!(matches!(r, Err(Error::RegistrationClosed)));

    // Réinscription. Une inscription refusée ne consomme pas le lien ; une acceptée, une seule fois.
    let link = create_registration_link(&s.db, season, admin, now).await.unwrap();
    assert_eq!(registration_link_season(&s.db, &link, now).await.unwrap(), Some((season, "S1".into())));
    let nameless = s.user_without_name("anonyme").await;
    let r = create_team_for_season(&s.db, season, "Refusée", nameless, Some(&link), now).await;
    assert!(matches!(r, Err(Error::MissingInGameName)));
    let reg = register_team_for_season(&s.db, team, season, players[0], true, Some(&link), now).await.unwrap();
    assert_eq!(team_roster(&s.db, reg.season_team_id).await.unwrap().members.len(), 4);
    assert_eq!(registration_link_season(&s.db, &link, now).await.unwrap(), None);
    let a = s.user("a").await;
    let invalid = async |link: &str, now| {
        let r = create_team_for_season(&s.db, season, "Nouvelle", a, Some(link), now).await;
        assert!(matches!(r, Err(Error::InvalidRegistrationLink)));
    };
    invalid(&link, now).await;
    invalid("inconnu", now).await;

    // Expiré, puis annulé ; d'une autre saison.
    let link = create_registration_link(&s.db, season, admin, now).await.unwrap();
    invalid(&link, at("2027-01-25T10:00:00Z")).await;
    let id = registration_links(&s.db, season).await.unwrap().into_iter().find(|l| l.token == link).unwrap().id;
    let other = preseason(&s, "S2", 4, Some(2)).await;
    cancel_registration_link(&s.db, other, id).await.unwrap();
    assert!(registration_link_season(&s.db, &link, now).await.unwrap().is_some(), "annulation d'une autre saison sans effet");
    let r = create_team_for_season(&s.db, other, "Ailleurs", a, Some(&link), now).await;
    assert!(matches!(r, Err(Error::InvalidRegistrationLink)));
    cancel_registration_link(&s.db, season, id).await.unwrap();
    invalid(&link, now).await;

    // Joueur relié exigé, comme à l'inscription habituelle.
    let link = create_registration_link(&s.db, season, admin, now).await.unwrap();
    sqlx::query("update organizations set import_required = true").execute(&s.db).await.unwrap();
    let c = s.user("c").await;
    let r = create_team_for_season(&s.db, season, "Non reliée", c, Some(&link), now).await;
    assert!(matches!(r, Err(Error::ImportLinkRequired)));
    sqlx::query("update organizations set import_required = false").execute(&s.db).await.unwrap();

    // Calendrier d'une division généré : plus de lien, ni ancien ni nouveau.
    let division = s.division(season, 1).await;
    s.week(division, 1, "regular").await;
    invalid(&link, now).await;
    assert_eq!(registration_link_season(&s.db, &link, now).await.unwrap(), None);
    assert!(matches!(create_registration_link(&s.db, season, admin, now).await, Err(Error::ScheduleExists)));
}

/// Tient le verrou de la saison pendant que `work` démarre, vérifie qu'il attend, puis valide `tx`.
async fn blocked_until_commit<T: Send + 'static>(
    tx: sqlx::Transaction<'static, sqlx::Postgres>,
    work: impl Future<Output = T> + Send + 'static,
) -> T {
    let task = tokio::spawn(work);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(!task.is_finished(), "doit attendre le verrou de la saison");
    tx.commit().await.unwrap();
    task.await.unwrap()
}

async fn season_locked(s: &Seed, season: uuid::Uuid) -> sqlx::Transaction<'static, sqlx::Postgres> {
    let mut tx = s.db.begin().await.unwrap();
    sqlx::query("select id from seasons where id = $1 for no key update").bind(season).execute(&mut *tx).await.unwrap();
    tx
}

/// Création et réinscription envoyées en même temps avec le même lien : une seule passe.
#[sqlx::test]
async fn deux_inscriptions_simultanees_avec_le_meme_lien(db: PgPool) {
    let s = Seed::new(db).await;
    let old = s.season("S0", "finished", "2026-01-05").await;
    let (old_st, players) = s.team_with_players(old, "Ancienne", None, 4).await;
    let team: uuid::Uuid =
        sqlx::query_scalar("select team_id from season_teams where id = $1").bind(old_st).fetch_one(&s.db).await.unwrap();
    let season = preseason(&s, "S1", 4, Some(2)).await;
    let now = at("2027-01-18T10:00:00Z");
    let cap = s.user("cap").await;
    let link = create_registration_link(&s.db, season, cap, now).await.unwrap();
    // Les deux sont en vol, arrêtées sur le verrou, avant que l'une ou l'autre ne lise le lien.
    let tx = season_locked(&s, season).await;
    let (db, captain) = (s.db.clone(), players[0]);
    let results = blocked_until_commit(tx, async move {
        let (a, b) = tokio::join!(
            create_team_for_season(&db, season, "Nouvelle", cap, Some(&link), now),
            register_team_for_season(&db, team, season, captain, true, Some(&link), now),
        );
        [a.map(drop), b.map(drop)]
    })
    .await;
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1, "{results:?}");
    assert!(results.iter().any(|r| matches!(r, Err(Error::InvalidRegistrationLink))), "{results:?}");
    let inscrites: i64 =
        sqlx::query_scalar("select count(*) from season_teams where season_id = $1").bind(season).fetch_one(&s.db).await.unwrap();
    assert_eq!(inscrites, 1);
}

/// Un calendrier généré pendant l'inscription : elle attend, puis est refusée sans consommer le lien. Et inversement, la
/// génération attend une inscription en cours.
#[sqlx::test]
async fn inscription_et_generation_des_calendriers_serialisees(db: PgPool) {
    let s = Seed::new(db).await;
    let season = preseason(&s, "S1", 4, Some(2)).await;
    let division = s.division(season, 1).await;
    for name in ["A", "B"] {
        s.team_with_players(season, name, Some(division), 4).await;
    }
    let now = at("2027-01-18T10:00:00Z");
    let cap = s.user("cap").await;
    let link = create_registration_link(&s.db, season, cap, now).await.unwrap();

    let tx = season_locked(&s, season).await;
    let db = s.db.clone();
    let generated =
        blocked_until_commit(tx, async move { splat_db::season::generate_division_schedule(&db, division).await }).await;
    generated.unwrap();
    sqlx::query("delete from matches").execute(&s.db).await.unwrap();
    sqlx::query("delete from weeks").execute(&s.db).await.unwrap();

    let mut tx = season_locked(&s, season).await;
    sqlx::query(
        "insert into weeks (organization_id, division_id, index, starts_at, ends_at)
         values ($1, $2, 1, '2027-06-07T00:00:00Z', '2027-06-13T00:00:00Z')",
    )
    .bind(s.org)
    .bind(division)
    .execute(&mut *tx)
    .await
    .unwrap();
    let (db, token) = (s.db.clone(), link.clone());
    let r = blocked_until_commit(tx, async move { create_team_for_season(&db, season, "Tardive", cap, Some(&token), now).await })
        .await;
    assert!(matches!(r, Err(Error::InvalidRegistrationLink)));
    assert!(registration_links(&s.db, season).await.unwrap()[0].used_at.is_none(), "lien rendu");
}
