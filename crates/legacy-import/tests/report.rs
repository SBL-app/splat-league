//! Rapport des classements (#53) sur un Postgres réel, après un import (#51) d'un instantané synthétique.
mod common;

use common::{game, team};
use serde_json::{Value, json};
use splat_legacy_import::check::analyze;
use splat_legacy_import::decisions::{Decisions, parse};
use splat_legacy_import::import::{Imported, Params, import};
use splat_legacy_import::legacy::*;
use splat_legacy_import::report::{Report, report};
use sqlx::PgPool;

/// Saison 1 (divisions 1 et 2), saison 2 (division 3). Division 1 : tournoi à 4, points 9 / 6 / 3 / 0.
fn base() -> LegacySnapshot {
    let season = |id, d: &str| Season { id, name: format!("Saison {id}"), start_date: Some(d.parse().unwrap()) };
    let div = |id, name: &str, season| Division { id, name: name.into(), season_id: Some(season) };
    let g = |id, t1, t2, a, b, week| Game { week: Some(week), ..game(id, t1, t2, Some((a, b))) };
    LegacySnapshot {
        seasons: vec![season(1, "2024-01-01"), season(2, "2024-06-03")],
        divisions: vec![div(1, "Division 1", 1), div(2, "Division 2", 1), div(3, "Division 1", 2)],
        statuses: vec![GameStatus { id: 1, name: Some("joué".into()) }],
        teams: vec![team(1, "Corail"), team(2, "Marlin"), team(3, "Poulpe"), team(4, "Requin")],
        games: vec![
            g(1, 1, 2, 4, 0, 1),
            g(2, 1, 3, 4, 1, 2),
            g(3, 1, 4, 4, 2, 3),
            g(4, 2, 3, 4, 0, 1),
            g(5, 2, 4, 4, 1, 2),
            g(6, 3, 4, 4, 3, 3),
        ],
        ..Default::default()
    }
}

/// `team_stat` tenu comme l'ancienne production : vainqueur selon `winner` s'il est renseigné, une ligne par
/// (équipe, division) dans l'ordre des équipes.
fn with_stats(mut s: LegacySnapshot) -> LegacySnapshot {
    let mut rows: std::collections::BTreeMap<(i64, i64), TeamStat> = Default::default();
    for g in &s.games {
        let (Some(a), Some(b)) = (g.score1, g.score2) else { continue };
        let first_wins = g.winner.map_or(a > b, |w| w == 1);
        for (t, won, lost, win) in [(g.team1_id, a, b, first_wins), (g.team2_id, b, a, !first_wins)] {
            let division = g.division_id.unwrap();
            let r = rows.entry((t, division)).or_insert(TeamStat {
                team_id: Some(t),
                division_id: Some(division),
                ..Default::default()
            });
            r.wins += i64::from(win);
            r.losses += i64::from(!win);
            r.points += if win { 3 } else { 0 };
            r.win_rounds += won;
            r.loose_rounds += lost;
        }
    }
    s.team_stats = rows.into_values().enumerate().map(|(i, r)| TeamStat { id: i as i64 + 1, ..r }).collect();
    s
}

fn stat(s: &mut LegacySnapshot, team: i64) -> &mut TeamStat {
    s.team_stats.iter_mut().find(|t| t.team_id == Some(team)).unwrap()
}

fn decisions(s: &LegacySnapshot, actions: &[(&str, Value)]) -> Decisions {
    let doc = |findings: &[splat_legacy_import::check::Finding]| {
        let mut map = serde_json::Map::new();
        for (key, v) in actions {
            let mut v = v.clone();
            if let Some(f) = findings.iter().find(|f| f.key == *key) {
                v["expected"] = f.expected.clone();
            }
            map.insert(key.to_string(), v);
        }
        parse(json!({ "version": 1, "decisions": map }).to_string().as_bytes()).unwrap()
    };
    let d = doc(&analyze(s, None).findings);
    doc(&analyze(s, Some(&d)).findings)
}

async fn imported(pool: &PgPool, s: &LegacySnapshot, d: &Decisions) -> Imported {
    let params = Params { guild_id: "g-rapport".into(), organization_name: "Org".into(), league_name: "Ligue".into() };
    import(pool, s, d, &params).await.unwrap()
}

async fn run(pool: &PgPool, s: &LegacySnapshot, actions: &[(&str, Value)]) -> Report {
    let d = decisions(s, actions);
    let i = imported(pool, s, &d).await;
    report(pool, s, &d, &i.mapping).await.unwrap()
}

/// (division, ancien id d'équipe, étape, cause, élément), triés.
fn gaps(r: &Report) -> Vec<(i64, i64, &str, &str, &str)> {
    let mut out: Vec<_> = r
        .divisions
        .iter()
        .flat_map(|d| {
            d.ecarts
                .iter()
                .flat_map(move |g| g.causes.iter().map(move |c| (d.ancien_id, g.ancien_id, g.etape, c.cause, c.element.as_str())))
        })
        .collect();
    out.sort();
    out
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn division_sans_ecart(pool: PgPool) {
    let r = run(&pool, &with_stats(base()), &[]).await;
    assert_eq!(r.divisions.len(), 3);
    assert_eq!(gaps(&r), []);
    let d1 = &r.divisions[0];
    assert_eq!(d1.equipes.len(), 4);
    for t in &d1.equipes {
        assert!(t.p.is_some() && t.p == t.r && t.r == t.n, "{t:?}");
    }
    assert_eq!(d1.equipes.iter().map(|t| t.r.unwrap().points).collect::<Vec<_>>(), [9, 6, 3, 0]);
    assert_eq!(r.summary().non_explique, 0);
    assert!(splat_legacy_import::report::markdown(&r).contains("Aucun écart."));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn causes_de_l_ancienne_production(pool: PgPool) {
    let mut s = base();
    s.games[0].winner = Some(2); // 4-0, mais `winner` donne la victoire à l'équipe 2
    let mut s = with_stats(s);
    stat(&mut s, 4).ties = 1;
    stat(&mut s, 3).points += 1;
    let r = run(&pool, &s, &[]).await;
    assert_eq!(
        gaps(&r),
        [
            (1, 1, "P→R", "winner_column", "game:1"),
            (1, 2, "P→R", "winner_column", "game:1"),
            (1, 3, "P→R", "team_stat_manual", "team_stat:3"),
            (1, 4, "P→R", "ties", "team_stat.ties = 1"),
        ]
    );
    assert_eq!(r.summary().non_explique, 0);
}

/// Match 7 (1 contre 4, 3-2) : constat `not_bo7`, compté tel quel dans R.
fn with_match_7() -> LegacySnapshot {
    let mut s = base();
    s.games.push(Game { week: Some(4), ..game(7, 1, 4, Some((3, 2))) });
    with_stats(s)
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn decision_exclude(pool: PgPool) {
    let r = run(&pool, &with_match_7(), &[("match:7", json!({ "action": "exclude" }))]).await;
    assert_eq!(gaps(&r), [(1, 1, "R→N", "owner_decision", "match:7"), (1, 4, "R→N", "owner_decision", "match:7")]);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn decision_historical(pool: PgPool) {
    let r = run(&pool, &with_match_7(), &[("match:7", json!({ "action": "historical", "score": [4, 2] }))]).await;
    assert_eq!(gaps(&r), [(1, 1, "R→N", "owner_decision", "match:7"), (1, 4, "R→N", "owner_decision", "match:7")]);
    let d1 = &r.divisions[0];
    let t1 = d1.equipes.iter().find(|t| t.ancien_id == 1).unwrap();
    assert_eq!((t1.r.unwrap().manches_gagnees, t1.n.unwrap().manches_gagnees), (15, 16));
}

/// « Seiche » (saison 1, division 2) absorbe « Seiche Team » (saison 2), dont une ligne `team_stat` périmée est
/// restée dans la division 2.
fn near_merge() -> LegacySnapshot {
    let mut s = base();
    s.teams.extend([team(5, "Seiche"), team(6, "Hippocampe"), team(7, "Seiche Team"), team(8, "Baleine")]);
    s.games.push(Game { division_id: Some(2), ..game(8, 5, 8, Some((4, 0))) });
    s.games.push(Game { division_id: Some(3), ..game(9, 7, 6, Some((4, 1))) });
    let mut s = with_stats(s);
    s.team_stats.push(TeamStat {
        id: 99,
        team_id: Some(7),
        division_id: Some(2),
        losses: 1,
        win_rounds: 1,
        loose_rounds: 4,
        ..Default::default()
    });
    s
}

fn merge() -> [(&'static str, Value); 1] {
    [("team-near:5-7", json!({ "action": "merge", "keep_name_of": 5 }))]
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn fusion_de_quasi_doublons(pool: PgPool) {
    let r = run(&pool, &near_merge(), &merge()).await;
    assert_eq!(
        gaps(&r),
        [(2, 7, "P→R", "team_stat_manual", "team_stat:99"), (2, 7, "R→N", "near_duplicate_merge", "team-near:5-7")]
    );
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn egalite_departagee_autrement(pool: PgPool) {
    let mut s = base();
    // 2, 3 et 4 à 3 points ; l'ancienne API garde l'ordre des lignes, le nouveau code départage aux manches.
    for (i, (a, b)) in [(3, (4, 0)), (4, (0, 4)), (5, (4, 3))] {
        (s.games[i].score1, s.games[i].score2) = (Some(a), Some(b));
    }
    let r = run(&pool, &with_stats(s), &[]).await;
    assert_eq!(
        gaps(&r),
        [
            (1, 2, "P→R", "tiebreak_order", "rang seul"),
            (1, 3, "P→R", "tiebreak_order", "rang seul"),
            (1, 4, "P→R", "tiebreak_order", "rang seul"),
        ]
    );
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn ecart_sans_cause(pool: PgPool) {
    let s = with_stats(base());
    let d = decisions(&s, &[]);
    let i = imported(&pool, &s, &d).await;
    // Match 3 (1 contre 4, 4-2) modifié directement dans la nouvelle base.
    sqlx::query("update matches set historical_score_b = 3 where historical_score_a = 4 and historical_score_b = 2")
        .execute(&pool)
        .await
        .unwrap();
    let r = report(&pool, &s, &d, &i.mapping).await.unwrap();
    assert_eq!(gaps(&r), [(1, 1, "R→N", "NON_EXPLIQUE", ""), (1, 4, "R→N", "NON_EXPLIQUE", "")]);
    assert_eq!(r.summary().non_explique, 2);
    assert!(splat_legacy_import::report::markdown(&r).contains("**NON_EXPLIQUE**"));
}

/// L'équipe 9 joue dans les divisions 1 et 2 de la saison 1 ; `set_division` la rattache à la 2 : le classement N de
/// la division 1 échoue (`UnknownTeam`), le rapport l'explique au lieu de planter.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn set_division_et_classement_incalculable(pool: PgPool) {
    let mut s = base();
    s.teams.extend([team(5, "Seiche"), team(9, "Dauphin")]);
    s.games.push(Game { week: Some(4), ..game(10, 9, 1, Some((0, 4))) });
    s.games.push(Game { division_id: Some(2), ..game(11, 9, 5, Some((4, 0))) });
    let r = run(&pool, &with_stats(s), &[("season-team:9:1", json!({ "action": "set_division", "division": 2 }))]).await;
    let d1 = &r.divisions[0];
    assert!(d1.n_erreur.is_some());
    // 4 et 9 à 0 point : l'ancienne API et le nouveau code ne les départagent pas de la même façon (P→R).
    let r_to_n: Vec<_> = d1.ecarts.iter().filter(|g| g.etape == "R→N").collect();
    assert_eq!((d1.ecarts.len(), r_to_n.len()), (7, 5));
    for g in r_to_n {
        assert_eq!(
            (g.etape, g.causes.len(), g.causes[0].cause, g.causes[0].element.as_str()),
            ("R→N", 1, "set_division", "season-team:9:1")
        );
    }
    assert!(r.divisions[1].n_erreur.is_none() && r.divisions[1].ecarts.is_empty());
    // Expliqué, mais bloquant : la page de classement du site échouera sur cette division.
    let summary = r.summary();
    assert_eq!((summary.non_explique, summary.divisions_n_impossible), (0, 1));
    assert!(r.blocking());
    assert!(splat_legacy_import::report::markdown(&r).contains("Classement N impossible"));
}

/// La fusion n'explique pas un écart de valeurs : match de l'équipe fusionnée modifié dans la nouvelle base.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn fusion_et_match_modifie(pool: PgPool) {
    let s = near_merge();
    let d = decisions(&s, &merge());
    let i = imported(&pool, &s, &d).await;
    let div3 = i.mapping.iter().find(|m| m.0 == "division" && m.1 == 3).unwrap().2;
    sqlx::query("update matches set historical_score_b = 2 where division_id = $1").bind(div3).execute(&pool).await.unwrap();
    let r = report(&pool, &s, &d, &i.mapping).await.unwrap();
    let in_div3: Vec<_> = gaps(&r).into_iter().filter(|g| g.0 == 3).collect();
    assert_eq!(in_div3, [(3, 6, "R→N", "NON_EXPLIQUE", ""), (3, 7, "R→N", "NON_EXPLIQUE", "")]);
    assert!(r.blocking());
}

/// Une équipe de N absente de `correspondance.csv` ne disparaît pas : ligne à part, `NON_EXPLIQUE`.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn equipe_hors_correspondance(pool: PgPool) {
    let s = with_stats(base());
    let d = decisions(&s, &[]);
    let mut mapping = imported(&pool, &s, &d).await.mapping;
    mapping.retain(|m| !(m.0 == "team" && m.1 == 4));
    let r = report(&pool, &s, &d, &mapping).await.unwrap();
    assert_eq!(gaps(&r), [(1, 0, "R→N", "NON_EXPLIQUE", ""), (1, 4, "R→N", "NON_EXPLIQUE", "")]);
    let orphan = r.divisions[0].equipes.iter().find(|t| t.ancien_id == 0).unwrap();
    assert!(orphan.equipe.contains("Requin") && orphan.r.is_none() && orphan.n.is_some());
}

/// `set_division` n'explique que le sens décidé : l'équipe 9 (matchs non joués dans les divisions 1 et 2) est
/// rattachée à la 2. Absente de N(1) : expliqué. Absente de N(2) par une erreur simulée : pas par `set_division`.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn set_division_dans_le_bon_sens(pool: PgPool) {
    let mut s = base();
    s.statuses.push(GameStatus { id: 2, name: Some("à jouer".into()) });
    s.teams.extend([team(5, "Seiche"), team(9, "Dauphin")]);
    s.games.push(Game { week: Some(4), status_id: Some(2), ..game(10, 9, 1, None) });
    s.games.push(Game { division_id: Some(2), status_id: Some(2), ..game(11, 9, 5, None) });
    let s = with_stats(s);
    let actions = [
        ("season-team:9:1", json!({ "action": "set_division", "division": 2 })),
        ("match:10", json!({ "action": "unplayed" })),
        ("match:11", json!({ "action": "unplayed" })),
    ];
    let d = decisions(&s, &actions);
    let i = imported(&pool, &s, &d).await;
    let team9 = i.mapping.iter().find(|m| m.0 == "team" && m.1 == 9).unwrap().2;
    sqlx::query("update season_teams set division_id = null where team_id = $1").bind(team9).execute(&pool).await.unwrap();
    let r = report(&pool, &s, &d, &i.mapping).await.unwrap();
    let of_9: Vec<_> = gaps(&r).into_iter().filter(|g| g.1 == 9 && g.2 == "R→N").collect();
    assert_eq!(
        of_9,
        [
            (1, 9, "R→N", "owner_decision", "match:10"),
            (1, 9, "R→N", "set_division", "season-team:9:1"),
            (2, 9, "R→N", "owner_decision", "match:11"),
        ]
    );
}
