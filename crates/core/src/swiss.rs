//! Classement des rondes suisses de pré-saison.

pub mod eligibility;
pub mod pairing;
pub mod placement;
pub mod seeding;

use std::collections::{HashMap, HashSet};
use std::hash::Hash;

use crate::tiebreak::{refine, until_stable};

#[derive(Debug, Clone)]
pub enum SwissResult<T> {
    Played { team_a: T, team_b: T, score_a: i32, score_b: i32 },
    NotPlayed { team_a: T, team_b: T },
    Bye { team_id: T },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwissStandingRow<T> {
    pub team_id: T,
    /// Matchs réellement joués. Byes et matchs non joués exclus (sert à l'éligibilité).
    pub played: i32,
    pub byes: i32,
    pub wins: i32,
    pub losses: i32,
    /// Somme des victoires des adversaires rencontrés.
    pub buchholz: i32,
    pub games_won: i32,
    pub games_lost: i32,
    pub game_diff: i32,
    /// 1 = premier. Rang partagé en cas d'égalité non tranchée.
    pub rank: usize,
}

/// Un bye vaut une victoire 4-0 : il crédite les manches d'un forfait sans compter de match joué.
pub const BYE_GAMES_WON: i32 = 4;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SwissError {
    #[error("identifiants d'équipe dupliqués")]
    DuplicateTeams,
    #[error("résultat avec une équipe inconnue")]
    UnknownTeam,
}

/// Victoires → Buchholz → différence de manches → confrontation directe → rang partagé. Pas de points (3/0) :
/// ce n'est pas la saison régulière. L'égalité non tranchée reste partagée, sans alerte staff (pré-saison indicative).
pub fn compute_swiss_standings<T: Clone + Ord + Hash>(
    team_ids: &[T],
    results: &[SwissResult<T>],
) -> Result<Vec<SwissStandingRow<T>>, SwissError> {
    if team_ids.iter().collect::<HashSet<_>>().len() != team_ids.len() {
        return Err(SwissError::DuplicateTeams);
    }
    let blank = |t: &T| SwissStandingRow {
        team_id: t.clone(),
        played: 0,
        byes: 0,
        wins: 0,
        losses: 0,
        buchholz: 0,
        games_won: 0,
        games_lost: 0,
        game_diff: 0,
        rank: 0,
    };
    let mut stats: HashMap<T, SwissStandingRow<T>> = team_ids.iter().map(|t| (t.clone(), blank(t))).collect();
    // Adversaires appariés, matchs joués et non joués confondus ; un bye n'en apporte aucun.
    let mut opponents: HashMap<T, Vec<T>> = team_ids.iter().map(|t| (t.clone(), vec![])).collect();

    for r in results {
        let (a, b) = match r {
            SwissResult::Bye { team_id } => {
                let t = stats.get_mut(team_id).ok_or(SwissError::UnknownTeam)?;
                t.byes += 1;
                t.wins += 1;
                t.games_won += BYE_GAMES_WON;
                continue;
            }
            SwissResult::Played { team_a, team_b, .. } | SwissResult::NotPlayed { team_a, team_b } => (team_a, team_b),
        };
        if !stats.contains_key(a) || !stats.contains_key(b) {
            return Err(SwissError::UnknownTeam);
        }
        opponents.get_mut(a).unwrap().push(b.clone());
        opponents.get_mut(b).unwrap().push(a.clone());
        let SwissResult::Played { score_a, score_b, .. } = r else { continue };
        for (t, won, lost) in [(a, *score_a, *score_b), (b, *score_b, *score_a)] {
            let row = stats.get_mut(t).unwrap();
            row.played += 1;
            row.games_won += won;
            row.games_lost += lost;
            if won > lost { row.wins += 1 } else { row.losses += 1 }
        }
    }
    // Second passage : le Buchholz lit les victoires de tout le monde, byes inclus.
    let wins: HashMap<T, i32> = stats.iter().map(|(k, v)| (k.clone(), v.wins)).collect();
    for row in stats.values_mut() {
        row.game_diff = row.games_won - row.games_lost;
        row.buchholz = opponents[&row.team_id].iter().map(|o| wins[o]).sum();
    }

    // Victoires obtenues contre les membres du groupe, matchs joués uniquement.
    let head_to_head = |id: &T, group: &[T]| -> i64 {
        results
            .iter()
            .filter_map(|r| match r {
                SwissResult::Played { team_a, team_b, score_a, score_b } if group.contains(team_a) && group.contains(team_b) => {
                    if team_a == id {
                        Some((score_a > score_b) as i64)
                    } else if team_b == id {
                        Some((score_b > score_a) as i64)
                    } else {
                        None
                    }
                }
                _ => None,
            })
            .sum()
    };

    let mut sorted = team_ids.to_vec();
    sorted.sort();
    let mut groups = vec![sorted];
    groups = refine(groups, |id, _| stats[id].wins as i64);
    groups = refine(groups, |id, _| stats[id].buchholz as i64);
    groups = refine(groups, |id, _| stats[id].game_diff as i64);
    groups = until_stable(groups, head_to_head);

    let mut rows = vec![];
    for g in groups {
        let rank = rows.len() + 1;
        for id in g {
            rows.push(SwissStandingRow { rank, ..stats[&id].clone() });
        }
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    type S = &'static str;

    fn played(a: S, b: S, sa: i32, sb: i32) -> SwissResult<S> {
        SwissResult::Played { team_a: a, team_b: b, score_a: sa, score_b: sb }
    }
    fn not_played(a: S, b: S) -> SwissResult<S> {
        SwissResult::NotPlayed { team_a: a, team_b: b }
    }
    fn bye(t: S) -> SwissResult<S> {
        SwissResult::Bye { team_id: t }
    }
    fn row(rows: &[SwissStandingRow<S>], t: S) -> &SwissStandingRow<S> {
        rows.iter().find(|r| r.team_id == t).unwrap()
    }
    fn ids(rows: &[SwissStandingRow<S>]) -> Vec<S> {
        rows.iter().map(|r| r.team_id).collect()
    }

    #[test]
    fn match_simple() {
        let rows = compute_swiss_standings(&["A", "B"], &[played("A", "B", 4, 2)]).unwrap();
        let (a, b) = (&rows[0], &rows[1]);
        assert_eq!(
            (a.team_id, a.played, a.wins, a.losses, a.games_won, a.games_lost, a.game_diff, a.rank),
            ("A", 1, 1, 0, 4, 2, 2, 1)
        );
        assert_eq!((b.team_id, b.played, b.wins, b.losses, b.game_diff, b.rank), ("B", 1, 0, 1, -2, 2));
    }

    #[test]
    fn buchholz() {
        let rows = compute_swiss_standings(
            &["A", "B", "C", "D", "E", "F"],
            &[played("A", "C", 4, 2), played("B", "D", 4, 2), played("C", "E", 4, 2), played("F", "D", 4, 2)],
        )
        .unwrap();
        assert_eq!((row(&rows, "A").wins, row(&rows, "A").buchholz), (1, 1));
        assert_eq!((row(&rows, "B").wins, row(&rows, "B").buchholz), (1, 0));
        assert!(row(&rows, "A").rank < row(&rows, "B").rank);
    }

    #[test]
    fn match_non_joue() {
        let rows = compute_swiss_standings(&["A", "B", "C"], &[not_played("A", "B"), played("B", "C", 4, 0)]).unwrap();
        let a = row(&rows, "A");
        assert_eq!((a.played, a.wins, a.losses, a.game_diff, a.buchholz), (0, 0, 0, 0, 1));
        let b = row(&rows, "B");
        assert_eq!((b.played, b.wins, b.game_diff, b.buchholz), (1, 1, 4, 0));
        assert_eq!(row(&rows, "C").buchholz, 1);
    }

    #[test]
    fn bye_victoire_4_0() {
        let rows = compute_swiss_standings(&["A", "B"], &[bye("A")]).unwrap();
        let a = row(&rows, "A");
        assert_eq!((a.wins, a.games_won, a.game_diff, a.byes, a.played, a.rank), (1, 4, 4, 1, 0, 1));
        assert_eq!(row(&rows, "B").rank, 2);
    }

    #[test]
    fn confrontation_directe() {
        let rows = compute_swiss_standings(
            &["B", "A", "C", "D", "E"],
            &[played("A", "B", 4, 2), played("C", "A", 4, 2), played("B", "D", 4, 2), played("D", "E", 4, 2)],
        )
        .unwrap();
        assert_eq!(ids(&rows), ["A", "B", "C", "D", "E"]);
        assert_eq!(rows.iter().map(|r| r.rank).collect::<Vec<_>>(), [1, 2, 3, 4, 5]);
    }

    #[test]
    fn rang_partage() {
        let rows = compute_swiss_standings(&["B", "A", "C"], &[bye("A"), bye("B")]).unwrap();
        assert_eq!(ids(&rows), ["A", "B", "C"]);
        assert_eq!(rows.iter().map(|r| r.rank).collect::<Vec<_>>(), [1, 1, 3]);
    }

    #[test]
    fn erreurs() {
        assert_eq!(compute_swiss_standings(&["A"], &[played("A", "X", 4, 0)]), Err(SwissError::UnknownTeam));
        assert_eq!(compute_swiss_standings(&["A"], &[not_played("A", "X")]), Err(SwissError::UnknownTeam));
        assert_eq!(compute_swiss_standings(&["A"], &[bye("X")]), Err(SwissError::UnknownTeam));
        assert_eq!(compute_swiss_standings::<S>(&["A", "A"], &[]), Err(SwissError::DuplicateTeams));
    }

    #[test]
    fn confrontation_reappliquee() {
        let rows = compute_swiss_standings(
            &["D", "C", "B", "A", "F", "E"],
            &[
                played("A", "B", 4, 2),
                played("A", "C", 4, 2),
                played("D", "A", 4, 2),
                played("B", "C", 4, 2),
                played("B", "D", 4, 2),
                played("C", "D", 4, 2),
                played("C", "E", 4, 2),
                played("D", "F", 4, 2),
                played("E", "A", 4, 2),
                played("F", "B", 4, 2),
            ],
        )
        .unwrap();
        assert_eq!(ids(&rows), ["A", "B", "C", "D", "E", "F"]);
        assert_eq!(rows.iter().map(|r| r.rank).collect::<Vec<_>>(), [1, 2, 3, 4, 5, 5]);
    }
}
