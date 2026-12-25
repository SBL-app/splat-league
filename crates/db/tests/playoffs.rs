//! Playoffs (#264) : élimination double, démarrage, corrections, classement final, playoffs repris.
mod common;

use common::{Seed, at};
use splat_core::Side;
use splat_core::playoffs::{PlayoffConfig, PlayoffFormat, PlayoffOutcome};
use splat_db::admin::create_division_with_playoffs;
use splat_db::closing::{finish_season, season_closing_report};
use splat_db::playoffs::*;
use splat_db::scores::{Outcome, staff_set_result};
use splat_db::season::generate_division_schedule;
use splat_db::standings::{division_standings, regular_standings};
use splat_db::week_config::week_config;
use splat_db::{Error, PlayoffsError};
use sqlx::PgPool;
use uuid::Uuid;

const NOW: &str = "2027-01-08T12:00:00Z";

/// Division de `n` équipes, phase régulière jouée : T1 > T2 > … Playoffs réglés. Renvoie (saison, division, équipes).
async fn finished(s: &Seed, n: usize, teams: usize, format: PlayoffFormat) -> (Uuid, Uuid, Vec<Uuid>) {
    let season = s.season("S1", "running", "2027-01-04").await;
    let div = s.division(season, 1).await;
    let week = s.week(div, 1, "regular").await;
    let mut st = vec![];
    for i in 1..=n {
        st.push(s.team_with_players(season, &format!("T{i}"), Some(div), 0).await.0);
    }
    for i in 0..n {
        for j in i + 1..n {
            s.played_match(div, week, st[i], st[j], "regular", "AAAA", None).await;
        }
    }
    set_division_playoffs(&s.db, div, Some(PlayoffConfig { teams, format })).await.unwrap();
    (season, div, st)
}

/// Matchs non joués : (id, équipe A, équipe B, tour).
async fn open(s: &Seed) -> Vec<(Uuid, String, String, i32)> {
    sqlx::query_as(
        "select m.id, ta.name, tb.name, m.playoff_round from matches m
         join season_teams a on a.id = m.team_a_id join teams ta on ta.id = a.team_id
         join season_teams b on b.id = m.team_b_id join teams tb on tb.id = b.team_id
         where m.kind = 'playoff' and m.status not in ('validated', 'forfeit') order by m.playoff_round, m.playoff_position",
    )
    .fetch_all(&s.db)
    .await
    .unwrap()
}

/// Le staff décide le match par forfait de `loser`, puis le tableau avance.
async fn forfeit(s: &Seed, div: Uuid, staff: Uuid, m: Uuid, loser: Side) {
    sqlx::query("update matches set status = 'scheduled' where id = $1").bind(m).execute(&s.db).await.unwrap();
    staff_set_result(&s.db, m, staff, Outcome::Forfeit(loser), None, at(NOW)).await.unwrap();
    advance_playoffs(&s.db, div).await.unwrap();
}

async fn ranking(s: &Seed, div: Uuid) -> Vec<(usize, String)> {
    let rows = division_standings(&s.db, div).await.unwrap().unwrap().rows;
    rows.into_iter().map(|l| (l.row.rank, l.team_name)).collect()
}

/// À 4, 6 et 8 équipes, tous les formats : chaque match se joue dans la semaine de son tour, personne ne joue deux fois la
/// même semaine et la moins bien classée gagne toujours (forfaits), jusqu'à la finale.
#[sqlx::test]
async fn tous_les_formats_jusqu_a_la_finale(db: PgPool) {
    let s = Seed::new(db).await;
    let staff = s.user("staff").await;
    let (season, div, _) = finished(&s, 9, 8, PlayoffFormat::Double).await;
    for teams in [4, 6, 8] {
        for format in PlayoffFormat::ALL {
            set_division_playoffs(&s.db, div, Some(PlayoffConfig { teams, format })).await.unwrap();
            let (weeks, _) = start_playoffs(&s.db, div, at(NOW)).await.unwrap();
            assert!(matches!(finish_season(&s.db, season, at(NOW)).await, Err(Error::SeasonNotFinished(_))));
            while let Some((m, a, b, _)) = open(&s).await.into_iter().next() {
                forfeit(&s, div, staff, m, if a < b { Side::A } else { Side::B }).await;
            }
            let state = bracket_state(&s.db, div).await.unwrap().unwrap();
            assert!(state.match_ids.iter().all(Option::is_some) && state.bracket.rounds() as usize == weeks);
            let wrong = "select count(*) from matches m where m.kind = 'playoff' and m.playoff_round <>
                         (select count(*) from weeks w join weeks x on x.id = m.week_id where w.kind = 'playoff' and w.index <= x.index)";
            assert_eq!(s.count(wrong).await, 0, "un tour par semaine");
            let twice = "select count(*) from (select 1 from (select week_id, team_a_id t from matches where kind = 'playoff'
                         union all select week_id, team_b_id from matches where kind = 'playoff') x group by week_id, t having count(*) > 1) y";
            assert_eq!(s.count(twice).await, 0);
            let r = ranking(&s, div).await;
            assert_eq!(r.iter().map(|x| x.0).collect::<Vec<_>>(), (1..=9).collect::<Vec<_>>());
            assert_eq!((r[0].1.clone(), r[8].1.as_str()), (format!("T{teams}"), "T9"), "{teams} {format:?}");
            // Remise à zéro pour le format suivant.
            for sql in ["delete from matches where kind = 'playoff'", "delete from weeks where kind = 'playoff'"] {
                sqlx::query(sql).execute(&s.db).await.unwrap();
            }
            sqlx::query("update season_teams set playoff_seed = null").execute(&s.db).await.unwrap();
        }
    }
}

#[sqlx::test]
async fn elimination_double_a_six_equipes(db: PgPool) {
    let s = Seed::new(db).await;
    let staff = s.user("staff").await;
    let (_, div, st) = finished(&s, 7, 6, PlayoffFormat::DoubleLowSeeds).await;
    assert_eq!(division_standings(&s.db, div).await.unwrap().unwrap().outcomes, [], "pas commencés : phase régulière");
    let PlayoffsStatus::Ready(plan) = playoffs_status(&s.db, div, at(NOW)).await.unwrap() else { panic!("prêts") };
    assert_eq!(plan.qualified.iter().map(|q| q.1.as_str()).collect::<Vec<_>>(), ["T1", "T2", "T3", "T4", "T5", "T6"]);
    assert_eq!(start_playoffs(&s.db, div, at(NOW)).await.unwrap(), (5, 2));
    assert!(matches!(playoffs_status(&s.db, div, at(NOW)).await.unwrap(), PlayoffsStatus::Started));
    // Une correction de la phase régulière ne change plus les qualifiées.
    sqlx::query("update matches set status = 'forfeit', forfeit_loser = 'A' where team_a_id = $1 and kind = 'regular'")
        .bind(st[5])
        .execute(&s.db)
        .await
        .unwrap();

    let names = |ms: Vec<(Uuid, String, String, i32)>| ms.into_iter().map(|m| format!("{}-{}", m.1, m.2)).collect::<Vec<_>>();
    let first = open(&s).await;
    assert_eq!(names(first.clone()), ["T1-T4", "T2-T3"]);
    forfeit(&s, div, staff, first[0].0, Side::A).await; // T4 bat T1
    assert_eq!(names(open(&s).await), ["T2-T3"], "le perdant le mieux classé n'est pas encore connu");
    // Rien n'en dépend encore : la correction est possible.
    staff_set_result(&s.db, first[0].0, staff, Outcome::Forfeit(Side::B), None, at(NOW)).await.unwrap();
    staff_set_result(&s.db, first[0].0, staff, Outcome::Forfeit(Side::A), None, at(NOW)).await.unwrap();
    forfeit(&s, div, staff, first[1].0, Side::B).await; // T2 bat T3
    let second = open(&s).await;
    assert_eq!(names(second.clone()), ["T4-T2", "T1-T6", "T3-T5"], "la 6e contre le perdant le mieux classé");
    let r = staff_set_result(&s.db, first[0].0, staff, Outcome::Forfeit(Side::B), None, at(NOW)).await;
    assert!(matches!(r, Err(Error::InvalidTransition(_))), "{r:?}");

    forfeit(&s, div, staff, second[1].0, Side::B).await; // T6 éliminée à sa première défaite
    // Le tour suivant du tableau des perdants attend l'autre match, celui-ci reste corrigeable.
    staff_set_result(&s.db, second[1].0, staff, Outcome::Forfeit(Side::A), None, at(NOW)).await.unwrap();
    staff_set_result(&s.db, second[1].0, staff, Outcome::Forfeit(Side::B), None, at(NOW)).await.unwrap();
    let st = division_standings(&s.db, div).await.unwrap().unwrap();
    let by = |n: &str| st.outcomes[st.rows.iter().position(|l| l.team_name == n).unwrap()];
    assert!(matches!(by("T6"), PlayoffOutcome::Out(_)));
    assert_eq!((by("T1"), by("T7")), (PlayoffOutcome::InRace, PlayoffOutcome::NotQualified));
    // Points et ordre de la phase régulière intacts, playoffs exclus.
    let regular = regular_standings(&s.db, div).await.unwrap().unwrap();
    assert_eq!((regular.rows[0].team_name.as_str(), regular.rows[0].row.played), ("T1", 6));
}

#[sqlx::test]
async fn deux_avancements_ou_demarrages_simultanes(db: PgPool) {
    let s = Seed::new(db).await;
    let (_, div, _) = finished(&s, 4, 4, PlayoffFormat::Double).await;
    let (a, b) = tokio::join!(start_playoffs(&s.db, div, at(NOW)), start_playoffs(&s.db, div, at(NOW)));
    let already = |r: &splat_db::Result<(usize, usize)>| matches!(r, Err(Error::Playoffs(PlayoffsError::AlreadyStarted)));
    assert!(a.is_ok() && already(&b) || b.is_ok() && already(&a), "{a:?} {b:?}");
    sqlx::query("update matches set status = 'forfeit', forfeit_loser = 'B' where kind = 'playoff'")
        .execute(&s.db)
        .await
        .unwrap();
    let (a, b) = tokio::join!(advance_playoffs(&s.db, div), advance_playoffs(&s.db, div));
    assert_eq!(a.unwrap() + b.unwrap(), 2, "finale du tableau principal et premier tour des perdants, une seule fois");
}

#[sqlx::test]
async fn demarrage_refuse_et_cloture(db: PgPool) {
    let s = Seed::new(db).await;
    let (season, div, st) = finished(&s, 5, 4, PlayoffFormat::Double).await;
    assert!(season_closing_report(&s.db, season).await.unwrap().divisions[0].playoffs_not_started);
    // T4 et T5 à égalité parfaite : leur match annulé, mêmes manches contre les autres.
    sqlx::query("delete from games g using matches m where m.id = g.match_id and m.team_a_id = $1")
        .bind(st[3])
        .execute(&s.db)
        .await
        .unwrap();
    sqlx::query("delete from matches where team_a_id = $1").bind(st[3]).execute(&s.db).await.unwrap();
    let blocked = playoffs_status(&s.db, div, at(NOW)).await.unwrap();
    assert!(matches!(blocked, PlayoffsStatus::Blocked(PlayoffsError::UnresolvedTie)), "{blocked:?}");
    assert!(matches!(start_playoffs(&s.db, div, at(NOW)).await, Err(Error::Playoffs(PlayoffsError::UnresolvedTie))));
    let week: Uuid = sqlx::query_scalar("select id from weeks").fetch_one(&s.db).await.unwrap();
    s.played_match(div, week, st[4], st[3], "tiebreak", "AAAA", None).await;
    let PlayoffsStatus::Ready(plan) = playoffs_status(&s.db, div, at(NOW)).await.unwrap() else { panic!("prêts") };
    assert_eq!(plan.qualified[3].1, "T5", "le départage compte");
}

#[sqlx::test]
async fn reglage_a_la_creation(db: PgPool) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "registration", "2027-01-04").await;
    let config = |teams| Some(PlayoffConfig { teams, format: PlayoffFormat::Double });
    let d = create_division_with_playoffs(&s.db, season, "D1", 1, config(6)).await.unwrap();
    assert_eq!(d.playoffs(), config(6));
    let bad = create_division_with_playoffs(&s.db, season, "D2", 2, config(2)).await;
    assert!(matches!(bad, Err(Error::Playoffs(PlayoffsError::InvalidSize))));
    assert_eq!(s.count("select count(*) from divisions").await, 1, "rien n'est créé");
    for i in 1..=5 {
        s.team_with_players(season, &format!("T{i}"), Some(d.id), 4).await;
    }
    // Avant le calendrier l'effectif peut encore changer : contrôle à la génération, puis à chaque réglage.
    assert!(matches!(generate_division_schedule(&s.db, d.id).await, Err(Error::Playoffs(PlayoffsError::NotEnoughTeams))));
    set_division_playoffs(&s.db, d.id, config(4)).await.unwrap();
    generate_division_schedule(&s.db, d.id).await.unwrap();
    assert!(matches!(set_division_playoffs(&s.db, d.id, config(6)).await, Err(Error::Playoffs(PlayoffsError::NotEnoughTeams))));
    let status = playoffs_status(&s.db, d.id, at(NOW)).await.unwrap();
    assert!(matches!(status, PlayoffsStatus::Blocked(PlayoffsError::SeasonNotRunning)));
    s.set_status(season, "finished").await;
    assert!(matches!(set_division_playoffs(&s.db, d.id, None).await, Err(Error::SeasonNotEditable(_))));
}

/// Les cartes d'une semaine sont communes à la saison : une semaine de playoffs créée après coup reprend celles de la semaine
/// de même numéro d'une autre division.
#[sqlx::test]
async fn cartes_reprises_d_une_autre_division(db: PgPool) {
    let s = Seed::new(db).await;
    let (season, div, _) = finished(&s, 4, 4, PlayoffFormat::Single).await;
    let d2 = s.division(season, 2).await;
    let w2 = s.week(d2, 2, "regular").await;
    sqlx::query(
        "insert into week_games (organization_id, week_id, number, mode, stage) select $1, $2, n, 'SZ', 'scorch-gorge' from generate_series(1, 7) n",
    )
    .bind(s.org)
    .bind(w2)
    .execute(&s.db)
    .await
    .unwrap();
    start_playoffs(&s.db, div, at(NOW)).await.unwrap();
    let weeks: Vec<Uuid> = sqlx::query_scalar("select id from weeks where division_id = $1 and kind = 'playoff' order by index")
        .bind(div)
        .fetch_all(&s.db)
        .await
        .unwrap();
    assert_eq!(week_config(&s.db, weeks[0]).await.unwrap(), week_config(&s.db, w2).await.unwrap());
    assert!(week_config(&s.db, weeks[0]).await.unwrap().is_some() && week_config(&s.db, weeks[1]).await.unwrap().is_none());
}

/// Saison III, division 1 : playoffs repris de Toornament, sans places de qualification, classement publié tel quel.
#[sqlx::test]
async fn playoffs_repris_de_la_saison_3(db: PgPool) {
    let s = Seed::new(db).await;
    let season = s.season("Saison III", "running", "2023-10-09").await;
    let div = s.division(season, 1).await;
    let mut st = vec![];
    for (rank, name) in (1..).zip(["Oro Jackson", "UBER BAGARRE !!", "Booyah Gang", "Hazard", "Mélodium", "Oyasumi"]) {
        let id = s.team_with_players(season, name, Some(div), 0).await.0;
        sqlx::query("insert into historical_standings (season_team_id, organization_id, rank, played, wins, draws, losses, forfeits, points, games_won, games_lost) values ($1, $2, $3, 0, 0, 0, 0, 0, 0, 0, 0)")
            .bind(id).bind(s.org).bind(rank).execute(&s.db).await.unwrap();
        st.push(id);
    }
    sqlx::query("update divisions set playoff_teams = 4").execute(&s.db).await.unwrap();
    let (oro, uber, booyah, hazard) = (st[0], st[1], st[2], st[3]);
    let weeks = [s.week(div, 6, "playoff").await, s.week(div, 7, "playoff").await];
    for (round, position, a, b, score) in [
        (1, 0, oro, hazard, Some((4, 0))),
        (1, 1, uber, booyah, None),
        (2, 0, oro, booyah, Some((2, 4))),
        (2, 1, uber, hazard, Some((4, 1))),
    ] {
        sqlx::query(
            "insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id, kind, status, forfeit_loser,
                                  historical_score_a, historical_score_b, playoff_round, playoff_position)
             values ($1, $2, $3, $3, $4, $5, 'playoff', case when $6::int is null then 'forfeit' else 'validated' end::match_status,
                     case when $6::int is null then 'A' end, $6, $7, $8, $9)",
        )
        .bind(s.org).bind(div).bind(weeks[round as usize - 1]).bind(a).bind(b)
        .bind(score.map(|s| s.0)).bind(score.map(|s| s.1)).bind(round).bind(position)
        .execute(&s.db).await.unwrap();
    }
    s.set_status(season, "finished").await;
    let names: Vec<String> = ranking(&s, div).await.into_iter().map(|r| r.1).collect();
    assert_eq!(names, ["Booyah Gang", "Oro Jackson", "UBER BAGARRE !!", "Hazard", "Mélodium", "Oyasumi"]);
    assert_eq!(regular_standings(&s.db, div).await.unwrap().unwrap().rows[0].team_name, "Oro Jackson");
}
