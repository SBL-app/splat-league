//! Classement de saison régulière (SPEC §10).

use std::collections::HashMap;
use std::hash::Hash;

use serde::{Deserialize, Serialize};

use crate::tiebreak::{refine, until_stable};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchKind {
    Regular,
    Tiebreak,
    Playoff,
    Preseason,
}

#[derive(Debug, Clone)]
pub struct PlayedMatch<T> {
    pub kind: MatchKind,
    pub team_a: T,
    pub team_b: T,
    pub score_a: i32,
    pub score_b: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StandingRow<T> {
    pub team_id: T,
    pub played: i32,
    pub wins: i32,
    pub losses: i32,
    pub points: i32,
    pub games_won: i32,
    pub games_lost: i32,
    pub game_diff: i32,
    pub rank: usize,
    /// Égalité non résolue ; ne déclencher une alerte staff qu'à la clôture de la saison.
    pub tied_needs_staff: bool,
}

pub const POINTS_WIN: i32 = 3;
pub const POINTS_LOSS: i32 = 0;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("match avec une équipe inconnue")]
pub struct UnknownTeam;

pub fn compute_standings<T: Clone + Ord + Hash>(
    team_ids: &[T],
    matches: &[PlayedMatch<T>],
) -> Result<Vec<StandingRow<T>>, UnknownTeam> {
    let mut stats: HashMap<T, StandingRow<T>> = team_ids
        .iter()
        .map(|t| {
            let row = StandingRow {
                team_id: t.clone(),
                played: 0,
                wins: 0,
                losses: 0,
                points: 0,
                games_won: 0,
                games_lost: 0,
                game_diff: 0,
                rank: 0,
                tied_needs_staff: false,
            };
            (t.clone(), row)
        })
        .collect();
    for m in matches {
        if !stats.contains_key(&m.team_a) || !stats.contains_key(&m.team_b) {
            return Err(UnknownTeam);
        }
        if m.kind != MatchKind::Regular {
            continue; // départage et playoffs : hors points et manches
        }
        for (t, won, lost) in [(&m.team_a, m.score_a, m.score_b), (&m.team_b, m.score_b, m.score_a)] {
            let r = stats.get_mut(t).unwrap();
            r.played += 1;
            r.games_won += won;
            r.games_lost += lost;
            if won > lost {
                r.wins += 1;
                r.points += POINTS_WIN;
            } else {
                r.losses += 1;
                r.points += POINTS_LOSS;
            }
        }
    }
    for r in stats.values_mut() {
        r.game_diff = r.games_won - r.games_lost;
    }

    // Résultats d'un côté contre l'autre au sein d'un groupe, pour un type de match donné.
    let within = |kind: MatchKind, id: &T, group: &[T], value: fn(i32, i32) -> i64| -> i64 {
        matches
            .iter()
            .filter(|m| m.kind == kind && group.contains(&m.team_a) && group.contains(&m.team_b))
            .map(|m| {
                if &m.team_a == id {
                    value(m.score_a, m.score_b)
                } else if &m.team_b == id {
                    value(m.score_b, m.score_a)
                } else {
                    0
                }
            })
            .sum()
    };

    let mut sorted = team_ids.to_vec();
    sorted.sort();
    let mut groups = vec![sorted];
    groups = refine(groups, |id, _| stats[id].points as i64);
    groups = refine(groups, |id, _| stats[id].game_diff as i64);
    groups = until_stable(groups, |id, g| {
        within(MatchKind::Regular, id, g, |o, p| if o > p { POINTS_WIN as i64 } else { POINTS_LOSS as i64 })
    });
    groups = until_stable(groups, |id, g| within(MatchKind::Tiebreak, id, g, |o, p| (o > p) as i64));

    let mut rows = vec![];
    for g in groups {
        let rank = rows.len() + 1;
        let tied = g.len() > 1;
        for id in g {
            rows.push(StandingRow { rank, tied_needs_staff: tied, ..stats[&id].clone() });
        }
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reg(a: &'static str, b: &'static str, sa: i32, sb: i32) -> PlayedMatch<&'static str> {
        PlayedMatch { kind: MatchKind::Regular, team_a: a, team_b: b, score_a: sa, score_b: sb }
    }
    fn tb(a: &'static str, b: &'static str) -> PlayedMatch<&'static str> {
        PlayedMatch { kind: MatchKind::Tiebreak, team_a: a, team_b: b, score_a: 4, score_b: 0 }
    }
    fn ids(rows: &[StandingRow<&'static str>]) -> Vec<&'static str> {
        rows.iter().map(|r| r.team_id).collect()
    }
    fn ranks(rows: &[StandingRow<&'static str>]) -> Vec<usize> {
        rows.iter().map(|r| r.rank).collect()
    }
    fn circle() -> Vec<PlayedMatch<&'static str>> {
        vec![reg("A", "B", 4, 2), reg("B", "C", 4, 2), reg("C", "A", 4, 2)]
    }

    #[test]
    fn points_et_equipe_sans_match() {
        let rows = compute_standings(&["A", "B", "C"], &[reg("A", "B", 4, 1)]).unwrap();
        let a = &rows[0];
        assert_eq!(
            (a.team_id, a.played, a.wins, a.losses, a.points, a.games_won, a.games_lost, a.game_diff, a.rank),
            ("A", 1, 1, 0, 3, 4, 1, 3, 1)
        );
        assert!(!a.tied_needs_staff);
        assert_eq!((rows[1].team_id, rows[1].played, rows[1].points, rows[1].rank), ("C", 0, 0, 2));
        assert_eq!((rows[2].team_id, rows[2].losses, rows[2].game_diff, rows[2].rank), ("B", 1, -3, 3));
    }

    #[test]
    fn difference_de_manches() {
        let rows = compute_standings(&["B", "A", "C", "D"], &[reg("A", "C", 4, 0), reg("B", "D", 4, 3)]).unwrap();
        assert_eq!(ids(&rows), ["A", "B", "D", "C"]);
        assert_eq!(ranks(&rows), [1, 2, 3, 4]);
    }

    #[test]
    fn confrontation_directe() {
        let rows = compute_standings(
            &["B", "A", "C", "D"],
            &[reg("A", "B", 4, 3), reg("A", "C", 4, 0), reg("D", "A", 4, 0), reg("B", "C", 4, 3), reg("B", "D", 4, 3)],
        )
        .unwrap();
        assert_eq!((rows[0].points, rows[0].game_diff, rows[1].points, rows[1].game_diff), (6, 1, 6, 1));
        assert_eq!(ids(&rows), ["A", "B", "D", "C"]);
        assert_eq!(ranks(&rows), [1, 2, 3, 4]);
        assert!(rows.iter().all(|r| !r.tied_needs_staff));
    }

    #[test]
    fn egalite_circulaire() {
        let rows = compute_standings(&["C", "B", "A", "D"], &circle()).unwrap();
        assert_eq!(ids(&rows), ["A", "B", "C", "D"]);
        assert_eq!(ranks(&rows), [1, 1, 1, 4]);
        assert_eq!(rows.iter().map(|r| r.tied_needs_staff).collect::<Vec<_>>(), [true, true, true, false]);
    }

    #[test]
    fn departage_par_matchs_tiebreak() {
        let mut ms = circle();
        ms.extend([tb("A", "B"), tb("A", "C"), tb("B", "C")]);
        let rows = compute_standings(&["C", "B", "A"], &ms).unwrap();
        assert_eq!(ids(&rows), ["A", "B", "C"]);
        assert_eq!(ranks(&rows), [1, 2, 3]);
        assert!(rows.iter().all(|r| !r.tied_needs_staff));
    }

    #[test]
    fn tiebreak_sans_points() {
        for r in compute_standings(&["A", "B"], &[tb("A", "B")]).unwrap() {
            assert_eq!((r.played, r.wins, r.losses, r.points, r.games_won, r.games_lost), (0, 0, 0, 0, 0, 0));
        }
    }

    #[test]
    fn confrontation_reappliquee_apres_scission() {
        let rows = compute_standings(
            &["A", "B", "C", "D", "E", "F"],
            &[
                reg("A", "B", 4, 2),
                reg("A", "C", 4, 2),
                reg("D", "A", 4, 2),
                reg("B", "C", 4, 2),
                reg("B", "D", 4, 2),
                reg("C", "D", 4, 2),
                reg("C", "E", 4, 2),
                reg("D", "F", 4, 2),
                reg("E", "A", 4, 2),
                reg("F", "B", 4, 2),
            ],
        )
        .unwrap();
        let top: Vec<_> = rows.iter().filter(|r| ["A", "B", "C", "D"].contains(&r.team_id)).cloned().collect();
        assert_eq!(ids(&top), ["A", "B", "C", "D"]);
        let r0 = rows[0].rank;
        assert_eq!(ranks(&top), [r0, r0 + 1, r0 + 2, r0 + 3]);
        assert!(top.iter().all(|r| !r.tied_needs_staff));
    }

    #[test]
    fn egalite_partielle() {
        let rows = compute_standings(
            &["A", "B", "C", "E", "F"],
            &[reg("A", "C", 4, 2), reg("B", "C", 4, 2), reg("C", "E", 4, 0), reg("E", "A", 4, 2), reg("F", "B", 4, 2)],
        )
        .unwrap();
        assert_eq!(ids(&rows), ["F", "A", "B", "C", "E"]);
        assert_eq!(ranks(&rows), [1, 2, 2, 4, 5]);
        assert_eq!(rows.iter().map(|r| r.tied_needs_staff).collect::<Vec<_>>(), [false, true, true, false, false]);
    }

    #[test]
    fn playoffs_hors_classement() {
        let po = PlayedMatch { kind: MatchKind::Playoff, team_a: "B", team_b: "A", score_a: 4, score_b: 0 };
        let rows = compute_standings(&["A", "B"], &[reg("A", "B", 4, 3), po]).unwrap();
        assert_eq!((rows[0].team_id, rows[0].played, rows[0].points, rows[0].games_won, rows[0].rank), ("A", 1, 3, 4, 1));
        assert_eq!((rows[1].team_id, rows[1].played, rows[1].points, rows[1].games_won, rows[1].rank), ("B", 1, 0, 3, 2));
    }

    #[test]
    fn preseason_hors_classement() {
        let pre = PlayedMatch { kind: MatchKind::Preseason, team_a: "B", team_b: "A", score_a: 4, score_b: 0 };
        let rows = compute_standings(&["A", "B"], &[reg("A", "B", 4, 3), pre]).unwrap();
        assert_eq!((rows[0].team_id, rows[0].played, rows[0].points, rows[0].games_won, rows[0].rank), ("A", 1, 3, 4, 1));
        assert_eq!((rows[1].team_id, rows[1].played, rows[1].points, rows[1].games_won, rows[1].rank), ("B", 1, 0, 3, 2));
    }

    #[test]
    fn equipe_inconnue() {
        assert_eq!(compute_standings(&["A"], &[reg("A", "X", 4, 0)]), Err(UnknownTeam));
    }

    mod equivalence {
        use super::*;
        use crate::Mode;
        use crate::score::{ConcludedMatch, ConcludedStatus, Game, Side, compute_score, forfeit_score, match_score};

        fn games(w: &str) -> Vec<Game> {
            w.chars()
                .enumerate()
                .map(|(i, c)| Game {
                    number: i as i32 + 1,
                    mode: Mode::SZ,
                    stage: "s1".into(),
                    winner: if c == 'A' { Side::A } else { Side::B },
                })
                .collect()
        }

        /// (type, équipe A, équipe B, manches, perdant du forfait)
        fn fixture() -> Vec<(MatchKind, &'static str, &'static str, &'static str, Option<Side>)> {
            use MatchKind::*;
            vec![
                (Regular, "A", "B", "ABABABA", None),
                (Regular, "A", "C", "AAAA", None),
                (Regular, "B", "C", "", Some(Side::B)),
                (Regular, "D", "A", "BABBAB", None),
                (Regular, "B", "D", "BBBB", None),
                (Regular, "C", "D", "AAAA", None),
                (Tiebreak, "A", "B", "AAAA", None),
            ]
        }

        fn standings(f: impl Fn(&ConcludedMatch, &[Game]) -> (i32, i32)) -> Vec<StandingRow<&'static str>> {
            let ms: Vec<_> = fixture()
                .into_iter()
                .map(|(kind, a, b, w, loser)| {
                    let status = if loser.is_some() { ConcludedStatus::Forfeit } else { ConcludedStatus::Validated };
                    let (score_a, score_b) =
                        f(&ConcludedMatch { status, forfeit_loser: loser, historical_score: None }, &games(w));
                    PlayedMatch { kind, team_a: a, team_b: b, score_a, score_b }
                })
                .collect();
            compute_standings(&["A", "B", "C", "D"], &ms).unwrap()
        }

        #[test]
        fn avant_apres_et_historique_equivalent_aux_manches() {
            let before = standings(|m, g| {
                let s = if m.status == ConcludedStatus::Forfeit {
                    forfeit_score(m.forfeit_loser.unwrap())
                } else {
                    compute_score(g).unwrap()
                };
                (s.a, s.b)
            });
            let after = standings(|m, g| {
                let s = match_score(m, g).unwrap();
                (s.a, s.b)
            });
            assert_eq!(before, after);
            let historical = standings(|m, g| {
                let h = match m.status {
                    ConcludedStatus::Forfeit => None,
                    ConcludedStatus::Validated => compute_score(g).ok().map(|s| (s.a, s.b)),
                };
                let s = match_score(&ConcludedMatch { historical_score: h, ..*m }, if h.is_some() { &[] } else { g }).unwrap();
                (s.a, s.b)
            });
            assert_eq!(before, historical);
        }
    }
}
