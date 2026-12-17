//! Playoffs optionnels en élimination simple (v2).

use crate::Side;
use crate::schedule::Pairing;

pub const PLAYOFF_SIZES: [usize; 3] = [2, 4, 8];

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PlayoffError {
    #[error("taille de tableau invalide (2, 4 ou 8)")]
    InvalidSize,
    #[error("pas assez d'équipes classées")]
    NotEnoughTeams,
    #[error("égalité non tranchée à la limite du top N")]
    UnresolvedTie,
}

pub fn is_playoff_size(n: usize) -> bool {
    PLAYOFF_SIZES.contains(&n)
}

/// Nombre de tours (= semaines) d'un tableau à élimination simple de n équipes.
pub fn playoff_rounds(n: usize) -> usize {
    n.trailing_zeros() as usize
}

/// Premier tour : seed 1 contre N, 2 contre N-1…, ordonné pour que 1 et 2 ne puissent se rencontrer qu'en finale
/// (ordre de tableau 1,8,4,5,2,7,3,6). Le mieux classé reçoit. `standings` : (équipe, rang) du classement final
/// ordonné. Refus si égalité non tranchée à la limite du top N.
pub fn first_playoff_round<T: Clone>(standings: &[(T, usize)], n: usize) -> Result<Vec<Pairing<T>>, PlayoffError> {
    if !is_playoff_size(n) {
        return Err(PlayoffError::InvalidSize);
    }
    if standings.len() < n {
        return Err(PlayoffError::NotEnoughTeams);
    }
    if standings.get(n).is_some_and(|s| s.1 == standings[n - 1].1) {
        return Err(PlayoffError::UnresolvedTie);
    }
    let mut seeds = vec![1usize];
    while seeds.len() < n {
        let len = seeds.len();
        seeds = seeds.iter().flat_map(|&s| [s, 2 * len + 1 - s]).collect();
    }
    let team = |seed: usize| standings[seed - 1].0.clone();
    Ok(seeds.chunks(2).map(|p| Pairing { home: team(p[0]), away: team(p[1]) }).collect())
}

/// Match d'un tour en cours, dans l'ordre du tableau ; `winner` absent tant qu'il n'est pas conclu.
pub struct PlayoffMatch<T> {
    pub pairing: Pairing<T>,
    pub winner: Option<Side>,
}

/// Tour suivant : vainqueurs appariés deux à deux. `None` tant qu'un match du tour n'a pas de vainqueur ;
/// liste vide après la finale.
pub fn next_playoff_round<T: Clone>(round: &[PlayoffMatch<T>]) -> Option<Vec<Pairing<T>>> {
    let winners: Vec<T> = round
        .iter()
        .map(|m| m.winner.map(|w| if w == Side::A { m.pairing.home.clone() } else { m.pairing.away.clone() }))
        .collect::<Option<_>>()?;
    Some(winners.as_chunks::<2>().0.iter().map(|[home, away]| Pairing { home: home.clone(), away: away.clone() }).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::score::forfeit_score;

    fn ranked(n: usize) -> Vec<(String, usize)> {
        (1..=n).map(|i| (format!("T{i}"), i)).collect()
    }
    fn pairs(r: &[Pairing<String>]) -> Vec<String> {
        r.iter().map(|p| format!("{}-{}", p.home, p.away)).collect()
    }

    #[test]
    fn tailles() {
        assert_eq!(pairs(&first_playoff_round(&ranked(5), 2).unwrap()), ["T1-T2"]);
        assert_eq!(pairs(&first_playoff_round(&ranked(6), 4).unwrap()), ["T1-T4", "T2-T3"]);
        assert_eq!(pairs(&first_playoff_round(&ranked(8), 8).unwrap()), ["T1-T8", "T4-T5", "T2-T7", "T3-T6"]);
        assert_eq!((playoff_rounds(2), playoff_rounds(4), playoff_rounds(8)), (1, 2, 3));
    }

    #[test]
    fn refus() {
        for n in [0, 1, 3, 6, 16] {
            assert_eq!(first_playoff_round(&ranked(16), n), Err(PlayoffError::InvalidSize));
        }
        assert_eq!(first_playoff_round(&ranked(3), 4), Err(PlayoffError::NotEnoughTeams));
        let tie = [("A", 1), ("B", 2), ("C", 2)];
        assert_eq!(first_playoff_round(&tie, 2), Err(PlayoffError::UnresolvedTie));
        let below = [("A", 1), ("B", 2), ("C", 3), ("D", 3)];
        assert_eq!(first_playoff_round(&below, 2).unwrap(), vec![Pairing { home: "A", away: "B" }]);
    }

    #[test]
    fn tour_suivant() {
        let m =
            |h: &'static str, a: &'static str, w: Option<Side>| PlayoffMatch { pairing: Pairing { home: h, away: a }, winner: w };
        let mut quarter =
            vec![m("T1", "T8", Some(Side::A)), m("T4", "T5", Some(Side::B)), m("T2", "T7", Some(Side::A)), m("T3", "T6", None)];
        assert!(next_playoff_round(&quarter).is_none());
        quarter[3].winner = Some(forfeit_score(Side::A).winner);
        assert_eq!(
            next_playoff_round(&quarter).unwrap(),
            vec![Pairing { home: "T1", away: "T5" }, Pairing { home: "T2", away: "T6" }]
        );
        assert_eq!(next_playoff_round(&[m("T1", "T2", Some(Side::B))]).unwrap(), vec![]);
    }
}
