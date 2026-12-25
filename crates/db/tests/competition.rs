//! Calendrier, configuration des semaines, classement, playoffs.
mod common;

use common::{Seed, at};
use splat_core::Mode;
use splat_core::playoffs::{PlayoffConfig, PlayoffFormat};
use splat_core::splatoon::STAGES;
use splat_db::playoffs::*;
use splat_db::season::generate_division_schedule;
use splat_db::standings::*;
use splat_db::week_config::*;
use splat_db::{Error, PlayoffsError, SeasonStatus};
use sqlx::PgPool;
use uuid::Uuid;

#[sqlx::test]
async fn calendrier(db: PgPool) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "registration", "2027-01-04").await;
    let div = s.division(season, 1).await;
    assert!(matches!(generate_division_schedule(&s.db, div).await, Err(Error::NotEnoughTeams(0))));
    for name in ["A", "B", "C", "D", "E"] {
        s.team_with_players(season, name, Some(div), 4).await;
    }
    assert_eq!(generate_division_schedule(&s.db, div).await.unwrap(), (6, 10));
    assert_eq!(s.count("select count(*) from weeks where kind = 'catchup'").await, 1);
    let first: String = sqlx::query_scalar("select starts_at::text from weeks where index = 1").fetch_one(&s.db).await.unwrap();
    assert_eq!(first, "2027-01-03 23:00:00+00");
    assert!(matches!(generate_division_schedule(&s.db, Uuid::nil()).await, Err(Error::DivisionNotFound)));
}

fn imposed() -> WeekConfig {
    WeekConfig::Imposed { games: (1..=7).map(|n| (n, Mode::SZ, STAGES[n as usize].id.to_string())).collect() }
}

fn pickban() -> WeekConfig {
    WeekConfig::Pickban {
        game0_stage: STAGES[0].id.into(),
        bans_per_turn: 2,
        games: (1..=7).map(|n| (n, if n % 2 == 0 { Mode::RM } else { Mode::SZ })).collect(),
        pools: vec![
            WeekPool { mode: Mode::SZ, stages: None },
            WeekPool { mode: Mode::RM, stages: Some(vec![STAGES[1].id.into(), STAGES[2].id.into()]) },
        ],
    }
}

#[sqlx::test]
async fn configuration_des_semaines(db: PgPool) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "registration", "2027-01-04").await;
    let divs = [s.division(season, 1).await, s.division(season, 2).await, s.division(season, 3).await];
    let mut weeks = vec![];
    for d in divs {
        for name in ["A", "B"] {
            s.team_with_players(season, &format!("{name}{d}"), Some(d), 4).await;
        }
        generate_division_schedule(&s.db, d).await.unwrap();
        weeks.push(
            sqlx::query_scalar::<_, Uuid>("select id from weeks where division_id = $1 and index = 1")
                .bind(d)
                .fetch_one(&s.db)
                .await
                .unwrap(),
        );
    }
    let w = weeks[0];
    assert_eq!(week_config(&s.db, w).await.unwrap(), None);
    set_week_config(&s.db, w, &imposed()).await.unwrap();
    assert_eq!(week_config(&s.db, w).await.unwrap(), Some(imposed()));
    set_week_config(&s.db, w, &pickban()).await.unwrap();
    assert_eq!(week_config(&s.db, w).await.unwrap(), Some(pickban()));
    set_week_config(&s.db, w, &imposed()).await.unwrap();
    assert_eq!(s.count("select count(*) from week_pools").await, 0, "retour en imposé : listes nettoyées");

    let status = season_weeks_config_status(&s.db, season, splat_db::DivisionKind::Division).await.unwrap();
    assert_eq!(status[0].state, WeekConfigState::Partial);
    assert_eq!(status[1].state, WeekConfigState::Missing);
    assert_eq!(set_season_week_config(&s.db, season, splat_db::DivisionKind::Division, 1, &pickban()).await.unwrap(), 3);
    assert_eq!(
        season_weeks_config_status(&s.db, season, splat_db::DivisionKind::Division).await.unwrap()[0].state,
        WeekConfigState::Configured
    );

    // Semaine figée dès qu'un match a dépassé « planifié » ; refus atomique sur la saison.
    sqlx::query("update matches set status = 'in_progress' where week_id = $1").bind(weeks[2]).execute(&s.db).await.unwrap();
    assert!(matches!(set_week_config(&s.db, weeks[2], &imposed()).await, Err(Error::WeekLocked)));
    assert!(matches!(
        set_season_week_config(&s.db, season, splat_db::DivisionKind::Division, 1, &imposed()).await,
        Err(Error::WeekLocked)
    ));
    assert_eq!(week_config(&s.db, weeks[0]).await.unwrap(), Some(pickban()));
}

#[sqlx::test]
async fn classement(db: PgPool) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "running", "2027-01-04").await;
    let div = s.division(season, 1).await;
    let week = s.week(div, 1, "regular").await;
    let mut st = vec![];
    for name in ["Alpha", "Bravo", "Charlie"] {
        st.push(s.team_with_players(season, name, Some(div), 0).await.0);
    }
    s.played_match(div, week, st[0], st[1], "regular", "AAAA", None).await;
    s.played_match(div, week, st[1], st[2], "regular", "", Some("A")).await; // Bravo perd par forfait
    s.played_match(div, week, st[2], st[0], "playoff", "AAAA", None).await;
    let res = division_standings(&s.db, div).await.unwrap().unwrap();
    assert_eq!((res.division.name.as_str(), res.division.season_status), ("D1", SeasonStatus::Running));
    let by = |n: &str| res.rows.iter().find(|r| r.team_name == n).unwrap().row.clone();
    assert_eq!((by("Alpha").played, by("Alpha").points), (1, 3));
    assert_eq!((by("Bravo").played, by("Bravo").losses, by("Bravo").games_lost), (2, 2, 8));
    assert_eq!((by("Charlie").points, by("Charlie").games_won), (3, 4));
    assert!(division_standings(&s.db, Uuid::nil()).await.unwrap().is_none());

    let seasons = list_seasons_with_divisions(&s.db, s.org).await.unwrap();
    assert_eq!(seasons[0].divisions[0].name, "D1");
    let id = upsert_discord_user(&s.db, "42", "old").await.unwrap();
    assert_eq!(upsert_discord_user(&s.db, "42", "new").await.unwrap(), id);
    assert_eq!(user_by_id(&s.db, id).await.unwrap().unwrap().discord_username, "new");
    assert!(organization_by_guild_id(&s.db, "g1").await.unwrap().is_some());
    assert!(organization_by_guild_id(&s.db, "zz").await.unwrap().is_none());
}

/// Division de 4 équipes, saison régulière jouée : T1 > T2 > T3 > T4.
async fn finished_division(s: &Seed) -> (Uuid, Vec<Uuid>) {
    let season = s.season("S1", "running", "2027-01-04").await;
    let div = s.division(season, 1).await;
    let mut st = vec![];
    for name in ["T1", "T2", "T3", "T4"] {
        st.push(s.team_with_players(season, name, Some(div), 0).await.0);
    }
    for i in 1..=4 {
        s.week(div, i, if i == 4 { "catchup" } else { "regular" }).await;
    }
    let week: Uuid = sqlx::query_scalar("select id from weeks where index = 1").fetch_one(&s.db).await.unwrap();
    for i in 0..4 {
        for j in i + 1..4 {
            s.played_match(div, week, st[i], st[j], "regular", "AAAA", None).await;
        }
    }
    (div, st)
}

/// Dernière semaine de la phase régulière.
const NOW: &str = "2027-01-08T12:00:00Z";

fn single(teams: usize) -> PlayoffConfig {
    PlayoffConfig { teams, format: PlayoffFormat::Single }
}

#[sqlx::test]
async fn playoffs(db: PgPool) {
    let s = Seed::new(db).await;
    let (div, st) = finished_division(&s).await;
    assert!(matches!(start_playoffs(&s.db, div, at(NOW)).await, Err(Error::Playoffs(PlayoffsError::Disabled))));
    assert!(matches!(set_division_playoffs(&s.db, div, Some(single(3))).await, Err(Error::Playoffs(PlayoffsError::InvalidSize))));
    assert!(matches!(
        set_division_playoffs(&s.db, div, Some(single(8))).await,
        Err(Error::Playoffs(PlayoffsError::NotEnoughTeams))
    ));
    set_division_playoffs(&s.db, div, Some(single(4))).await.unwrap();

    assert_eq!(start_playoffs(&s.db, div, at(NOW)).await.unwrap(), (2, 2));
    assert!(matches!(start_playoffs(&s.db, div, at(NOW)).await, Err(Error::Playoffs(PlayoffsError::AlreadyStarted))));
    assert!(matches!(set_division_playoffs(&s.db, div, None).await, Err(Error::Playoffs(PlayoffsError::AlreadyStarted))));
    let indexes: Vec<i32> =
        sqlx::query_scalar("select index from weeks where kind = 'playoff' order by index").fetch_all(&s.db).await.unwrap();
    assert_eq!(indexes, [5, 6]);
    let pairs: Vec<(Uuid, Uuid)> =
        sqlx::query_as("select team_a_id, team_b_id from matches where kind = 'playoff' order by playoff_position")
            .fetch_all(&s.db)
            .await
            .unwrap();
    assert_eq!(pairs, [(st[0], st[3]), (st[1], st[2])]);

    assert_eq!(advance_playoffs(&s.db, div).await.unwrap(), 0, "tour incomplet");
    let semis: Vec<Uuid> = sqlx::query_scalar("select id from matches where kind = 'playoff' order by playoff_position")
        .fetch_all(&s.db)
        .await
        .unwrap();
    for (m, winner) in semis.iter().zip(["B", "A"]) {
        sqlx::query("update matches set status = 'validated' where id = $1").bind(m).execute(&s.db).await.unwrap();
        for n in 1..=4 {
            s.game(*m, n, "SZ", "scorch-gorge", winner).await;
        }
    }
    assert_eq!(advance_playoffs(&s.db, div).await.unwrap(), 1);
    assert_eq!(advance_playoffs(&s.db, div).await.unwrap(), 0, "idempotent");
    let final_: (Uuid, Uuid, i32) =
        sqlx::query_as("select team_a_id, team_b_id, playoff_round from matches where playoff_round = 2")
            .fetch_one(&s.db)
            .await
            .unwrap();
    assert_eq!(final_, (st[3], st[1], 2));
}

#[sqlx::test]
async fn playoffs_refus(db: PgPool) {
    let s = Seed::new(db).await;
    let (div, st) = finished_division(&s).await;
    set_division_playoffs(&s.db, div, Some(single(4))).await.unwrap();
    let week: Uuid = sqlx::query_scalar("select id from weeks where index = 2").fetch_one(&s.db).await.unwrap();
    sqlx::query(
        "insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id) values ($1, $2, $3, $3, $4, $5)",
    )
    .bind(s.org)
    .bind(div)
    .bind(week)
    .bind(st[0])
    .bind(st[1])
    .execute(&s.db)
    .await
    .unwrap();
    assert!(matches!(start_playoffs(&s.db, div, at(NOW)).await, Err(Error::Playoffs(PlayoffsError::RegularSeasonNotOver(1)))));
    assert_eq!(s.count("select count(*) from weeks where kind = 'playoff'").await, 0);
}

#[sqlx::test]
async fn playoffs_sur_scores_historiques(db: PgPool) {
    let s = Seed::new(db).await;
    let (div, st) = finished_division(&s).await;
    sqlx::query("delete from games").execute(&s.db).await.unwrap();
    sqlx::query("update matches set historical_score_a = 4, historical_score_b = 0").execute(&s.db).await.unwrap();
    set_division_playoffs(&s.db, div, Some(single(4))).await.unwrap();
    assert_eq!(start_playoffs(&s.db, div, at(NOW)).await.unwrap(), (2, 2));
    let pairs: Vec<(Uuid, Uuid)> =
        sqlx::query_as("select team_a_id, team_b_id from matches where kind = 'playoff' order by playoff_position")
            .fetch_all(&s.db)
            .await
            .unwrap();
    assert_eq!(pairs, [(st[0], st[3]), (st[1], st[2])]);
}
