//! Appariement d'une ronde suisse : haut contre bas, sans revanche, bye unique.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;

use crate::schedule::{Pairing, Round};

#[derive(Debug, Clone)]
pub struct SwissPairingInput<T> {
    /// Ordre de référence, du plus fort au plus faible : seeding à la ronde 1, classement suisse ensuite.
    pub order: Vec<T>,
    /// Victoires courantes par équipe (byes inclus). Une équipe absente vaut 0.
    pub wins: HashMap<T, i32>,
    /// Rencontres déjà jouées ou déjà appariées, dans n'importe quel sens.
    pub met: Vec<(T, T)>,
    /// Équipes ayant déjà reçu un bye.
    pub byes_used: Vec<T>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SwissPairingError {
    #[error("au moins 2 équipes requises")]
    TooFewTeams,
    #[error("identifiants d'équipe dupliqués")]
    DuplicateTeam,
    #[error("aucun appariement valide")]
    NoValidPairing,
}

/// Bye = dernière équipe de `order` sans bye antérieur. Les autres sont groupées par victoires (ordre conservé) ;
/// un groupe impair fait descendre sa plus faible en tête du groupe suivant. Chaque équipe, de la mieux placée à la
/// moins bien placée, prend l'adversaire libre le plus bas de son groupe n'ayant pas déjà été rencontré, puis des
/// groupes suivants. Recherche avec retour arrière : un appariement sans revanche est trouvé s'il existe.
// ponytail: pire cas exponentiel quand aucun appariement n'existe ; sans souci pour des effectifs de ligue (< 30).
pub fn pair_swiss_round<T: Clone + Eq + Hash>(input: &SwissPairingInput<T>) -> Result<Round<T>, SwissPairingError> {
    let order = &input.order;
    if order.len() < 2 {
        return Err(SwissPairingError::TooFewTeams);
    }
    if order.iter().collect::<HashSet<_>>().len() != order.len() {
        return Err(SwissPairingError::DuplicateTeam);
    }
    let mut teams: Vec<usize> = (0..order.len()).collect();
    let mut bye = None;
    if order.len() % 2 == 1 {
        let k = teams.iter().rposition(|&i| !input.byes_used.contains(&order[i])).ok_or(SwissPairingError::NoValidPairing)?;
        bye = Some(order[teams.remove(k)].clone());
    }

    // Groupes de bilan décroissant (tri stable : ordre de `order` conservé), avec flotteurs.
    let wins = |i: usize| input.wins.get(&order[i]).copied().unwrap_or(0);
    teams.sort_by_key(|&i| std::cmp::Reverse(wins(i)));
    let mut groups: Vec<Vec<usize>> = vec![];
    for i in teams {
        match groups.last_mut() {
            Some(g) if wins(g[0]) == wins(i) => g.push(i),
            _ => groups.push(vec![i]),
        }
    }
    for g in 0..groups.len() {
        if groups[g].len() % 2 == 1 {
            // Le total est pair : un groupe impair n'est jamais le dernier.
            let floater = groups[g].pop().expect("groupe impair non vide");
            groups[g + 1].insert(0, floater);
        }
    }
    // Séquence plate + groupe de chaque position ; la recherche travaille sur les positions.
    let flat: Vec<usize> = groups.iter().flatten().copied().collect();
    let group_of: Vec<usize> = groups.iter().enumerate().flat_map(|(g, v)| v.iter().map(move |_| g)).collect();
    let index: HashMap<&T, usize> = order.iter().enumerate().map(|(i, t)| (t, i)).collect();
    let met: HashSet<(usize, usize)> = input
        .met
        .iter()
        .filter_map(|(a, b)| Some((*index.get(a)?, *index.get(b)?)))
        .flat_map(|(a, b)| [(a, b), (b, a)])
        .collect();

    let remaining: Vec<usize> = (0..flat.len()).collect();
    let mut chosen = vec![];
    if !search(&remaining, &flat, &group_of, &met, &mut chosen) {
        return Err(SwissPairingError::NoValidPairing);
    }
    let pairings = chosen
        .into_iter()
        .map(|(a, b)| {
            let (a, b) = (flat[a].min(flat[b]), flat[a].max(flat[b]));
            Pairing { home: order[a].clone(), away: order[b].clone() }
        })
        .collect();
    Ok(Round { pairings, bye })
}

/// Apparie `remaining` (positions dans `flat`) ; `chosen` reçoit les paires. Candidats : groupe du premier, du bas
/// vers le haut, puis les autres groupes dans l'ordre.
fn search(
    remaining: &[usize],
    flat: &[usize],
    group_of: &[usize],
    met: &HashSet<(usize, usize)>,
    chosen: &mut Vec<(usize, usize)>,
) -> bool {
    let Some((&first, rest)) = remaining.split_first() else {
        return true;
    };
    let same = rest.iter().rev().filter(|&&p| group_of[p] == group_of[first]);
    let other = rest.iter().filter(|&&p| group_of[p] != group_of[first]);
    for &cand in same.chain(other) {
        if met.contains(&(flat[first], flat[cand])) {
            continue;
        }
        let left: Vec<usize> = rest.iter().copied().filter(|&p| p != cand).collect();
        chosen.push((first, cand));
        if search(&left, flat, group_of, met, chosen) {
            return true;
        }
        chosen.pop();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(n: u32) -> SwissPairingInput<u32> {
        SwissPairingInput { order: (1..=n).collect(), wins: HashMap::new(), met: vec![], byes_used: vec![] }
    }

    fn pairs(r: &Round<u32>) -> Vec<(u32, u32)> {
        r.pairings.iter().map(|p| (p.home, p.away)).collect()
    }

    #[test]
    fn round_one_seeded_top_vs_bottom() {
        let r = pair_swiss_round(&input(8)).unwrap();
        assert_eq!(pairs(&r), vec![(1, 8), (2, 7), (3, 6), (4, 5)]);
        assert_eq!(r.bye, None);
    }

    #[test]
    fn win_groups_pair_among_themselves() {
        let mut i = input(8);
        i.wins = [(1, 1), (3, 1), (5, 1), (7, 1)].into();
        let r = pair_swiss_round(&i).unwrap();
        assert_eq!(pairs(&r), vec![(1, 7), (3, 5), (2, 8), (4, 6)]);
    }

    #[test]
    fn odd_group_floats_weakest_to_next_group() {
        let mut i = input(6);
        i.wins = [(1, 1), (2, 1), (3, 1)].into();
        let r = pair_swiss_round(&i).unwrap();
        // 3 descend en tête du groupe 0-victoire : (1,2) puis 3 contre 6, 4 contre 5.
        assert_eq!(pairs(&r), vec![(1, 2), (3, 6), (4, 5)]);
    }

    #[test]
    fn avoids_rematch_by_climbing_candidates() {
        let mut i = input(4);
        i.met = vec![(4, 1)];
        let r = pair_swiss_round(&i).unwrap();
        assert_eq!(pairs(&r), vec![(1, 3), (2, 4)]);
    }

    #[test]
    fn backtracks_when_greedy_would_fail() {
        // Glouton : 1-4 puis 2-3 déjà joué → échec ; il faut défaire 1-4.
        let mut i = input(4);
        i.met = vec![(2, 3), (1, 2)];
        let r = pair_swiss_round(&i).unwrap();
        assert_eq!(pairs(&r), vec![(1, 3), (2, 4)]);
    }

    #[test]
    fn crosses_groups_when_group_has_no_free_pairing() {
        let mut i = input(4);
        i.wins = [(1, 1), (2, 1)].into();
        i.met = vec![(1, 2), (3, 4)];
        let r = pair_swiss_round(&i).unwrap();
        assert_eq!(pairs(&r), vec![(1, 3), (2, 4)]);
    }

    #[test]
    fn bye_goes_to_last_without_previous_bye() {
        let mut i = input(5);
        assert_eq!(pair_swiss_round(&i).unwrap().bye, Some(5));
        i.byes_used = vec![5];
        let r = pair_swiss_round(&i).unwrap();
        assert_eq!(r.bye, Some(4));
        assert_eq!(pairs(&r), vec![(1, 5), (2, 3)]);
    }

    #[test]
    fn bye_impossible_when_everyone_had_one() {
        let mut i = input(3);
        i.byes_used = vec![1, 2, 3];
        assert_eq!(pair_swiss_round(&i), Err(SwissPairingError::NoValidPairing));
    }

    #[test]
    fn already_met_pair_is_impossible() {
        let mut i = input(2);
        i.met = vec![(2, 1)];
        assert_eq!(pair_swiss_round(&i), Err(SwissPairingError::NoValidPairing));
    }

    #[test]
    fn too_few_and_duplicates() {
        assert_eq!(pair_swiss_round(&input(0)), Err(SwissPairingError::TooFewTeams));
        assert_eq!(pair_swiss_round(&input(1)), Err(SwissPairingError::TooFewTeams));
        let mut i = input(4);
        i.order[3] = 1;
        assert_eq!(pair_swiss_round(&i), Err(SwissPairingError::DuplicateTeam));
    }

    #[test]
    fn four_rounds_never_repeat_a_pairing() {
        for n in [8u32, 9] {
            let mut i = input(n);
            let mut seen = HashSet::new();
            for _ in 0..4 {
                let r = pair_swiss_round(&i).unwrap();
                for p in &r.pairings {
                    assert!(seen.insert((p.home.min(p.away), p.home.max(p.away))), "revanche {p:?}");
                    // Victoire du mieux classé (domicile).
                    *i.wins.entry(p.home).or_insert(0) += 1;
                    i.met.push((p.home, p.away));
                }
                if let Some(b) = r.bye {
                    *i.wins.entry(b).or_insert(0) += 1;
                    i.byes_used.push(b);
                }
                // Nouvel ordre : victoires décroissantes, puis ordre initial.
                i.order.sort_by_key(|t| (std::cmp::Reverse(i.wins.get(t).copied().unwrap_or(0)), *t));
            }
            assert_eq!(i.byes_used.iter().collect::<HashSet<_>>().len(), i.byes_used.len());
        }
    }
}
