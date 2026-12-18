mod common;

use common::{Seed, at};
use splat_core::Side;
use splat_db::public::*;
use splat_db::{MatchStatus, SeasonStatus};
use sqlx::PgPool;
use uuid::Uuid;

async fn scheduled(s: &Seed, div: Uuid, week: Uuid, a: Uuid, b: Uuid) -> Uuid {
    sqlx::query_scalar(
        "insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id)
         values ($1, $2, $3, $3, $4, $5) returning id",
    )
    .bind(s.org)
    .bind(div)
    .bind(week)
    .bind(a)
    .bind(b)
    .fetch_one(&s.db)
    .await
    .unwrap()
}

#[sqlx::test]
async fn accueil_inscription_et_en_cours(db: PgPool) {
    let s = Seed::new(db).await;
    let running = s.season("Cours", "running", "2027-01-04").await;
    let d = s.division(running, 1).await;
    s.week(d, 1, "regular").await;
    let w2 = s.week(d, 2, "regular").await;
    sqlx::query("update weeks set starts_at = '2027-01-11T00:00:00Z' where id = $1").bind(w2).execute(&s.db).await.unwrap();
    s.week(d, 3, "playoff").await;
    let reg = s.season("Inscr", "registration", "2027-06-07").await;
    for n in ["zeta", "Alpha", "mu"] {
        s.team_with_players(reg, n, None, 1).await;
    }
    s.season("Fini", "finished", "2026-01-05").await;
    let home = home_summary(&s.db, s.org, at("2027-01-05T00:00:00Z")).await.unwrap();
    let r = home.running.unwrap();
    assert_eq!((r.name.as_str(), r.current_week, r.regular_weeks), ("Cours", 1, 2));
    let names: Vec<_> = home.registration.unwrap().teams.into_iter().map(|t| t.name).collect();
    assert_eq!(names, ["Alpha", "mu", "zeta"]);
    assert_eq!(home.finished.len(), 1);
    // Autre organisation : rien.
    let other = Seed::with_guild(s.db.clone(), "g2").await;
    let empty = home_summary(&s.db, other.org, at("2027-01-05T00:00:00Z")).await.unwrap();
    assert!(empty.running.is_none() && empty.registration.is_none() && empty.finished.is_empty());

    let page = season_page(&s.db, reg).await.unwrap().unwrap();
    assert_eq!(page.registered_teams.unwrap().len(), 3);
    let page = season_page(&s.db, running).await.unwrap().unwrap();
    assert!(page.registered_teams.is_none());
    assert_eq!((page.status, page.weeks.len(), page.divisions.len()), (SeasonStatus::Running, 3, 1));
    assert!(season_page(&s.db, Uuid::new_v4()).await.unwrap().is_none());
}

#[sqlx::test]
async fn calendrier_report_forfait_et_match_sans_manches(db: PgPool) {
    let s = Seed::new(db).await;
    let season = s.season("S", "running", "2027-01-04").await;
    let d = s.division(season, 1).await;
    let (w1, w2) = (s.week(d, 1, "regular").await, s.week(d, 2, "regular").await);
    let (a, _) = s.team_with_players(season, "A", Some(d), 2).await;
    let (b, _) = s.team_with_players(season, "B", Some(d), 2).await;
    let (c, _) = s.team_with_players(season, "C", Some(d), 2).await;
    let played = s.played_match(d, w1, a, b, "regular", "AABAA", None).await;
    let forfeit = s.played_match(d, w1, a, c, "regular", "", Some("B")).await;
    let postponed = scheduled(&s, d, w1, b, c).await;
    sqlx::query("update matches set week_id = $2 where id = $1").bind(postponed).bind(w2).execute(&s.db).await.unwrap();
    s.game(played, 0, "SZ", "scorch-gorge", "B").await;

    let sched = division_schedule(&s.db, d).await.unwrap().unwrap();
    assert_eq!(sched.weeks.len(), 2);
    let m = |id| sched.weeks.iter().flat_map(|w| &w.matches).find(|m| m.id == id).unwrap();
    let sc = m(played).score.unwrap();
    assert_eq!((sc.a, sc.b), (4, 1));
    let sc = m(forfeit).score.unwrap();
    assert_eq!((sc.a, sc.b, m(forfeit).status), (4, 0, MatchStatus::Forfeit));
    assert!(m(postponed).postponed && m(postponed).score.is_none());
    assert!(!m(played).postponed);
    assert_eq!(sched.weeks[1].matches.len(), 1);
    assert!(division_schedule(&s.db, Uuid::new_v4()).await.unwrap().is_none());

    let page = match_page(&s.db, played).await.unwrap().unwrap();
    assert_eq!(page.games.len(), 6);
    assert!(page.games[0].is_pickban && !page.games[1].is_pickban);
    assert_eq!((page.team_a.name.as_str(), page.roster_a.len(), page.roster_b.len()), ("A", 2, 2));
    let page = match_page(&s.db, postponed).await.unwrap().unwrap();
    assert!(page.postponed && page.games.is_empty() && page.score.is_none());
    assert_eq!((page.week.index, page.original_week.index), (2, 1));
    let page = match_page(&s.db, forfeit).await.unwrap().unwrap();
    assert!(page.games.is_empty() && page.score.is_some());
    assert!(match_page(&s.db, Uuid::new_v4()).await.unwrap().is_none());
}

#[sqlx::test]
async fn pick_ban_du_match(db: PgPool) {
    let s = Seed::new(db).await;
    let season = s.season("S", "running", "2027-01-04").await;
    let d = s.division(season, 1).await;
    let w = s.week(d, 1, "regular").await;
    let (a, _) = s.team_with_players(season, "A", Some(d), 1).await;
    let (b, _) = s.team_with_players(season, "B", Some(d), 1).await;
    let m = scheduled(&s, d, w, a, b).await;
    for (kind, side, stage) in [("ban", "A", Some("x")), ("pick", "B", Some("y")), ("ban", "B", None)] {
        sqlx::query(
            "insert into pickban_actions (organization_id, match_id, game_number, kind, side, stage)
             values ($1, $2, 1, $3::pickban_kind, $4, $5)",
        )
        .bind(s.org)
        .bind(m)
        .bind(kind)
        .bind(side)
        .bind(stage)
        .execute(&s.db)
        .await
        .unwrap();
    }
    let page = match_page(&s.db, m).await.unwrap().unwrap();
    assert_eq!(page.pickban.len(), 3);
    assert_eq!(page.pickban[1].side, Side::B);
}

#[sqlx::test]
async fn equipes_et_joueur_sur_deux_saisons(db: PgPool) {
    let s = Seed::new(db).await;
    let s1 = s.season("S1", "finished", "2026-01-05").await;
    let s2 = s.season("S2", "running", "2027-01-04").await;
    let (d1, d2) = (s.division(s1, 1).await, s.division(s2, 2).await);
    let w1 = s.week(d1, 1, "regular").await;
    let w2 = s.week(d2, 1, "regular").await;
    let ta = s.team("Alpha").await;
    let tb = s.team("Bravo").await;
    let tc = s.team("Charlie").await;
    let (a1, b1) = (s.season_team(s1, ta, Some(d1)).await, s.season_team(s1, tb, Some(d1)).await);
    let (c2, b2) = (s.season_team(s2, tc, Some(d2)).await, s.season_team(s2, tb, Some(d2)).await);
    let player = s.user("joueur").await;
    let cap = s.user("cap").await;
    s.roster(s1, a1, player, false).await;
    s.roster(s1, a1, cap, true).await;
    s.roster(s2, c2, player, true).await;
    s.roster(s2, b2, s.user("autre").await, true).await;
    s.played_match(d1, w1, a1, b1, "regular", "AAAA", None).await;
    s.played_match(d2, w2, c2, b2, "regular", "ABBBB", None).await;
    sqlx::query("insert into in_game_names (user_id, name, valid_from) values ($1, 'Neuf#0002', '2021-01-01T00:00:00Z')")
        .bind(player)
        .execute(&s.db)
        .await
        .unwrap();

    let dir = teams_directory(&s.db, s.org).await.unwrap();
    assert_eq!(dir.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["Alpha", "Bravo", "Charlie"]);
    assert_eq!(dir[0].last_season.as_ref().unwrap().name, "S1");
    assert_eq!(dir[1].last_season.as_ref().unwrap().name, "S2");
    assert_eq!(dir[1].last_division.as_ref().unwrap().rank, 2);

    let page = team_page(&s.db, tb).await.unwrap().unwrap();
    assert_eq!(page.seasons.iter().map(|x| x.season.name.as_str()).collect::<Vec<_>>(), ["S2", "S1"]);
    let st = page.seasons[0].standing.as_ref().unwrap();
    assert_eq!((st.rank, st.wins, st.games_won, st.points), (1, 1, 4, 3));
    let alpha = team_page(&s.db, ta).await.unwrap().unwrap();
    assert_eq!(alpha.seasons[0].captains, ["cap"]);
    assert_eq!(alpha.seasons[0].roster.len(), 2);

    let p = player_page(&s.db, player).await.unwrap().unwrap();
    assert_eq!((p.in_game_name.as_deref(), p.in_game_names.len()), (Some("Neuf#0002"), 2));
    let teams: Vec<_> = p.seasons.iter().map(|x| (x.season.name.as_str(), x.team.name.as_str())).collect();
    assert_eq!(teams, [("S2", "Charlie"), ("S1", "Alpha")]);
    assert_eq!(p.seasons[1].standing.as_ref().unwrap().wins, 1);
    assert_eq!(p.seasons[0].standing.as_ref().unwrap().wins, 0);

    assert!(team_page(&s.db, Uuid::new_v4()).await.unwrap().is_none());
    assert!(player_page(&s.db, Uuid::new_v4()).await.unwrap().is_none());
    // Aucune donnée non publique dans les sorties.
    let out = format!("{dir:?} {page:?} {alpha:?} {p:?}");
    assert!(!out.contains("discord_id") && !out.contains("d-joueur") && !out.contains("session_token"));
}

#[sqlx::test]
async fn saison_brouillon_masquee_et_transfert_ordonne(db: PgPool) {
    let s = Seed::new(db).await;
    let ok = s.season("Ok", "running", "2026-01-05").await;
    let draft = s.season("Brouillon", "draft", "2027-01-04").await;
    let (dok, dd) = (s.division(ok, 1).await, s.division(draft, 1).await);
    let wd = s.week(dd, 1, "regular").await;
    let team = s.team("T").await;
    let other = s.team("U").await;
    let (t_ok, t_dr) = (s.season_team(ok, team, Some(dok)).await, s.season_team(draft, team, Some(dd)).await);
    let u_dr = s.season_team(draft, other, Some(dd)).await;
    let m = scheduled(&s, dd, wd, t_dr, u_dr).await;
    let u = s.user("joueur").await;
    s.roster(ok, t_ok, u, false).await;
    s.roster(draft, t_dr, u, false).await;

    assert!(season_page(&s.db, draft).await.unwrap().is_none());
    assert!(division_schedule(&s.db, dd).await.unwrap().is_none());
    assert!(match_page(&s.db, m).await.unwrap().is_none());
    assert_eq!(team_page(&s.db, team).await.unwrap().unwrap().seasons.len(), 1);
    assert_eq!(teams_directory(&s.db, s.org).await.unwrap()[0].last_season.as_ref().unwrap().name, "Ok");
    assert_eq!(player_page(&s.db, u).await.unwrap().unwrap().seasons.len(), 1);

    // Joueur transféré dans la saison : plus récent d'abord, de façon stable.
    let (ta, tb) = (s.team("A").await, s.team("B").await);
    let (sa, sb) = (s.season_team(ok, ta, Some(dok)).await, s.season_team(ok, tb, Some(dok)).await);
    let v = s.user("vagabond").await;
    for (st, joined) in [(sa, "2026-01-06T00:00:00Z"), (sb, "2026-02-01T00:00:00Z")] {
        sqlx::query(
            "insert into roster_entries (organization_id, season_id, season_team_id, user_id, joined_at)
             values ($1, $2, $3, $4, $5::timestamptz)",
        )
        .bind(s.org)
        .bind(ok)
        .bind(st)
        .bind(v)
        .bind(joined)
        .execute(&s.db)
        .await
        .unwrap();
        sqlx::query(
            "update roster_entries set left_at = joined_at + interval '1 day' where season_team_id = $1 and user_id = $2",
        )
        .bind(st)
        .bind(v)
        .execute(&s.db)
        .await
        .unwrap();
    }
    let names: Vec<_> = player_page(&s.db, v).await.unwrap().unwrap().seasons.into_iter().map(|x| x.team.name).collect();
    assert_eq!(names, ["B", "A"]);
}
