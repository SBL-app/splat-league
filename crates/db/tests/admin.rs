mod common;

use common::Seed;
use splat_db::admin::*;
use splat_db::season::generate_division_schedule;
use splat_db::{Error, SeasonStatus};
use sqlx::PgPool;

#[sqlx::test]
async fn schema_contraintes(db: PgPool) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "draft", "2027-01-04").await;
    let div = s.division(season, 1).await;
    let (a, ua) = s.team_with_players(season, "A", Some(div), 1).await;
    let (b, _) = s.team_with_players(season, "B", Some(div), 0).await;
    let org = organization_settings(&s.db, s.org).await.unwrap();
    assert_eq!((org.timezone.as_str(), org.pickban_timeout_sec), ("Europe/Paris", 120));

    // Un joueur actif dans deux équipes de la même saison → unicité violée.
    let dup =
        sqlx::query("insert into roster_entries (organization_id, season_id, season_team_id, user_id) values ($1, $2, $3, $4)")
            .bind(s.org)
            .bind(season)
            .bind(b)
            .bind(ua[0])
            .execute(&s.db)
            .await
            .unwrap_err();
    assert_eq!(dup.as_database_error().unwrap().constraint(), Some("roster_entries_active_player"));

    let week = s.week(div, 1, "regular").await;
    let same = sqlx::query(
        "insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id) values ($1, $2, $3, $3, $4, $4)",
    )
    .bind(s.org)
    .bind(div)
    .bind(week)
    .bind(a)
    .execute(&s.db)
    .await
    .unwrap_err();
    assert_eq!(same.as_database_error().unwrap().constraint(), Some("matches_distinct_teams"));

    // Suppression d'une division → season_teams.division_id passe à NULL.
    sqlx::query("delete from matches").execute(&s.db).await.unwrap();
    sqlx::query("delete from divisions where id = $1").bind(div).execute(&s.db).await.unwrap();
    assert_eq!(s.count("select count(*) from season_teams where division_id is null").await, 2);
}

#[sqlx::test]
async fn organisation(db: PgPool) {
    let s = Seed::new(db).await;
    let patch = OrganizationSettingsPatch {
        name: Some("Ligue".into()),
        timezone: Some("America/New_York".into()),
        pickban_timeout_sec: Some(90),
        staff_role_id: Some(Some("123".into())),
        ..Default::default()
    };
    let org = update_organization_settings(&s.db, s.org, patch).await.unwrap();
    assert_eq!((org.name.as_str(), org.timezone.as_str(), org.pickban_timeout_sec), ("Ligue", "America/New_York", 90));
    assert_eq!(organization_settings(&s.db, s.org).await.unwrap().staff_role_id.as_deref(), Some("123"));

    let bad = |p: OrganizationSettingsPatch| update_organization_settings(&s.db, s.org, p);
    assert!(matches!(
        bad(OrganizationSettingsPatch { name: Some(" ".into()), ..Default::default() }).await,
        Err(Error::InvalidSetting(_))
    ));
    assert!(matches!(
        bad(OrganizationSettingsPatch { pickban_timeout_sec: Some(10), ..Default::default() }).await,
        Err(Error::InvalidSetting(_))
    ));
    assert!(matches!(
        bad(OrganizationSettingsPatch { admin_role_id: Some(Some("abc".into())), ..Default::default() }).await,
        Err(Error::InvalidSetting(_))
    ));
    assert!(matches!(
        bad(OrganizationSettingsPatch { timezone: Some("Mars/Olympus".into()), ..Default::default() }).await,
        Err(Error::InvalidTimezone(_))
    ));

    // Fuseau verrouillé par une saison en inscription.
    s.season("S1", "registration", "2027-01-04").await;
    let tz = OrganizationSettingsPatch { timezone: Some("Europe/Paris".into()), ..Default::default() };
    assert!(matches!(bad(tz.clone()).await, Err(Error::TimezoneLocked)));
    let same = OrganizationSettingsPatch { timezone: Some("America/New_York".into()), ..Default::default() };
    assert!(bad(same).await.is_ok());
}

#[sqlx::test]
async fn saisons_et_transitions(db: PgPool) {
    let s = Seed::new(db).await;
    assert_eq!(list_leagues(&s.db, s.org).await.unwrap().len(), 1);
    let season = create_season(&s.db, s.league, "S1", "2027-01-04", 1, None).await.unwrap();
    assert_eq!(season.status, SeasonStatus::Draft);
    assert_eq!(season.first_monday_str(), "2027-01-04");
    assert!(matches!(create_season(&s.db, s.league, "S", "2027-01-05", 1, None).await, Err(Error::NotAMonday(_))));
    assert!(matches!(create_season(&s.db, s.league, "S", "2027-01-04", 3, None).await, Err(Error::InvalidSetting(_))));

    // Avec pré-saison : elle finit au premier lundi, et elle est obligatoire.
    let pre = create_season(&s.db, s.league, "P", "2027-02-01", 1, Some(4)).await.unwrap();
    let config = splat_db::preseason::preseason_config(&s.db, pre.id).await.unwrap().unwrap();
    assert_eq!((config.rounds, config.first_monday.as_str(), config.min_matches), (4, "2027-01-04", None));
    assert_eq!(splat_db::preseason::preseason_config(&s.db, season.id).await.unwrap(), None);
    assert_eq!(s.count("select count(*) from seasons where preseason_required").await, 1);
    for weeks in [0, 17] {
        let r = create_season(&s.db, s.league, "S", "2027-02-01", 1, Some(weeks)).await;
        assert!(matches!(r, Err(Error::InvalidSetting(_))));
    }

    let id = season.id;
    let up = update_season(&s.db, id, SeasonPatch { name: Some("S1 bis".into()), catchup_weeks: Some(2), ..Default::default() })
        .await
        .unwrap();
    assert_eq!((up.name.as_str(), up.catchup_weeks), ("S1 bis", 2));

    assert!(matches!(set_season_status(&s.db, id, SeasonStatus::Running).await, Err(Error::InvalidTransition(_))));
    set_season_status(&s.db, id, SeasonStatus::Registration).await.unwrap();
    match set_season_status(&s.db, id, SeasonStatus::Running).await {
        Err(Error::SeasonNotReady(missing)) => assert_eq!(missing, ["no division"]),
        other => panic!("{other:?}"),
    }
    let div = create_division(&s.db, id, "D1", 1).await.unwrap();
    match set_season_status(&s.db, id, SeasonStatus::Running).await {
        Err(Error::SeasonNotReady(missing)) => assert_eq!(missing.len(), 2),
        other => panic!("{other:?}"),
    }
    for name in ["A", "B", "C"] {
        s.team_with_players(id, name, Some(div.id), 4).await;
    }
    let (weeks, matches) = generate_division_schedule(&s.db, div.id).await.unwrap();
    assert_eq!((weeks, matches), (5, 3)); // 3 rondes + 2 rattrapage, 1 match par ronde
    assert!(matches!(
        update_season(&s.db, id, SeasonPatch { first_monday: Some("2027-01-11".into()), ..Default::default() }).await,
        Err(Error::ScheduleExists)
    ));
    let overview = season_admin_overview(&s.db, id).await.unwrap();
    assert_eq!(overview.divisions[0].team_count, 3);
    assert!(overview.divisions[0].has_schedule);
    assert_eq!(overview.divisions[0].matches_by_status.get("unscheduled"), Some(&3));
    assert_eq!(overview.unplaced_team_count, 0);
    set_season_status(&s.db, id, SeasonStatus::Running).await.unwrap();
    assert!(matches!(set_season_status(&s.db, id, SeasonStatus::Draft).await, Err(Error::InvalidTransition(_))));
}

#[sqlx::test]
async fn divisions(db: PgPool) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "registration", "2027-01-04").await;
    let d1 = create_division(&s.db, season, "D1", 1).await.unwrap();
    assert!(matches!(create_division(&s.db, season, "Autre", 1).await, Err(Error::RankTaken(1))));
    assert!(matches!(create_division(&s.db, season, "Zéro", 0).await, Err(Error::InvalidRank)));
    let d2 = create_division(&s.db, season, "D2", 2).await.unwrap();
    assert!(matches!(update_division(&s.db, d2.id, None, Some(1)).await, Err(Error::RankTaken(1))));
    let renamed = update_division(&s.db, d2.id, Some("Deux"), Some(3)).await.unwrap();
    assert_eq!((renamed.name.as_str(), renamed.rank), ("Deux", 3));

    s.team_with_players(season, "A", Some(d1.id), 4).await;
    s.team_with_players(season, "B", Some(d1.id), 4).await;
    assert!(matches!(delete_division(&s.db, d1.id).await, Err(Error::DivisionNotEmpty)));
    delete_division(&s.db, d2.id).await.unwrap();

    generate_division_schedule(&s.db, d1.id).await.unwrap();
    assert!(matches!(generate_division_schedule(&s.db, d1.id).await, Err(Error::ScheduleExists)));
    assert_eq!(clear_division_schedule(&s.db, d1.id).await.unwrap(), (2, 1));
    generate_division_schedule(&s.db, d1.id).await.unwrap();
    sqlx::query("update matches set status = 'scheduled'").execute(&s.db).await.unwrap();
    assert!(matches!(clear_division_schedule(&s.db, d1.id).await, Err(Error::ScheduleStarted)));

    s.set_status(season, "running").await;
    assert!(matches!(create_division(&s.db, season, "D9", 9).await, Err(Error::SeasonNotEditable(SeasonStatus::Running))));
}

#[sqlx::test]
async fn referents_et_recherche(db: PgPool) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "draft", "2027-01-04").await;
    let div = s.division(season, 1).await;
    let (bob, alice) = (s.user("bob").await, s.user("Alice").await);
    set_division_staff(&s.db, div, &[bob, alice, bob]).await.unwrap();
    let names: Vec<_> = list_division_staff(&s.db, div).await.unwrap().into_iter().map(|u| u.discord_username).collect();
    assert_eq!(names, ["Alice", "bob"]);
    set_division_staff(&s.db, div, &[bob]).await.unwrap();
    assert_eq!(list_division_staff(&s.db, div).await.unwrap().len(), 1);
    assert!(matches!(set_division_staff(&s.db, div, &[uuid::Uuid::nil()]).await, Err(Error::UserNotFound(_))));
    set_division_staff(&s.db, div, &[]).await.unwrap();
    assert!(list_division_staff(&s.db, div).await.unwrap().is_empty());

    add_division_staff(&s.db, div, bob).await.unwrap();
    add_division_staff(&s.db, div, alice).await.unwrap();
    add_division_staff(&s.db, div, alice).await.unwrap();
    assert_eq!(list_division_staff(&s.db, div).await.unwrap().len(), 2);
    remove_division_staff(&s.db, div, bob).await.unwrap();
    remove_division_staff(&s.db, div, bob).await.unwrap();
    assert_eq!(list_division_staff(&s.db, div).await.unwrap().len(), 1);
    assert!(matches!(add_division_staff(&s.db, div, uuid::Uuid::nil()).await, Err(Error::UserNotFound(_))));

    s.user("al_x").await;
    assert_eq!(search_users(&s.db, s.org, "AL", 20).await.unwrap().len(), 2);
    assert_eq!(search_users(&s.db, s.org, "al", 1).await.unwrap().len(), 1);
    assert_eq!(search_users(&s.db, s.org, "_", 20).await.unwrap().len(), 1, "_ échappé");
}
