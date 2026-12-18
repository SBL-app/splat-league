//! Seeding de la ronde 1 de pré-saison et format suggéré.

use std::collections::HashSet;
use std::hash::Hash;

#[derive(Debug, Clone)]
pub struct PreseasonSeed<T> {
    pub team_id: T,
    /// Division de la saison précédente, rang 1 = plus haute. `None` = nouvelle équipe (aucun historique).
    pub previous_division_rank: Option<i32>,
    /// Rang final dans cette division, 1 = premier. `None` si l'équipe a joué sans classement connu.
    pub previous_rank: Option<i32>,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum SeedingError {
    #[error("identifiants d'équipe dupliqués")]
    DuplicateTeam,
    #[error("rang inférieur à 1")]
    InvalidRank,
}

/// Ordre de référence de la ronde 1 : du plus fort au plus faible.
/// `shuffle` est injecté pour rendre l'aléatoire testable ; il doit renvoyer une permutation de son entrée.
pub fn seed_preseason<T: Clone + Eq + Hash + Ord>(
    teams: &[PreseasonSeed<T>],
    shuffle: impl FnOnce(Vec<T>) -> Vec<T>,
) -> Result<Vec<T>, SeedingError> {
    if teams.iter().map(|t| &t.team_id).collect::<HashSet<_>>().len() != teams.len() {
        return Err(SeedingError::DuplicateTeam);
    }
    if teams.iter().any(|t| t.previous_division_rank.is_some_and(|r| r < 1) || t.previous_rank.is_some_and(|r| r < 1)) {
        return Err(SeedingError::InvalidRank);
    }
    let mut known: Vec<_> = teams.iter().filter_map(|t| Some((t.previous_division_rank?, t))).collect();
    // Sans rang connu : après les classées de sa division (`false < true`), par `team_id`.
    known.sort_by_key(|(div, t)| (*div, t.previous_rank.is_none(), t.previous_rank, t.team_id.clone()));
    let mut order: Vec<T> = known.into_iter().map(|(_, t)| t.team_id.clone()).collect();
    let new: Vec<T> = teams.iter().filter(|t| t.previous_division_rank.is_none()).map(|t| t.team_id.clone()).collect();
    if !new.is_empty() {
        order.extend(shuffle(new));
    }
    Ok(order)
}

/// Nombre de rondes suggéré à l'admin : ⌈log₂ N⌉, minimum 1.
pub fn suggested_swiss_rounds(team_count: usize) -> usize {
    if team_count <= 2 { 1 } else { (usize::BITS - (team_count - 1).leading_zeros()) as usize }
}

/// Minimum de matchs joués par défaut quand la pré-saison est obligatoire : ⌈rondes / 2⌉.
pub fn default_min_preseason_matches(rounds: usize) -> usize {
    rounds.div_ceil(2)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seed(id: &'static str, div: Option<i32>, rank: Option<i32>) -> PreseasonSeed<&'static str> {
        PreseasonSeed { team_id: id, previous_division_rank: div, previous_rank: rank }
    }
    fn ranked() -> Vec<PreseasonSeed<&'static str>> {
        vec![
            seed("d2b", Some(2), Some(2)),
            seed("d1c", Some(1), Some(3)),
            seed("d2a", Some(2), Some(1)),
            seed("d1a", Some(1), Some(1)),
            seed("d1b", Some(1), Some(2)),
        ]
    }

    #[test]
    fn divisions_puis_rang() {
        let order = seed_preseason(&ranked(), |_| panic!("aucune nouvelle équipe")).unwrap();
        assert_eq!(order, ["d1a", "d1b", "d1c", "d2a", "d2b"]);
    }

    #[test]
    fn nouvelles_equipes_en_fin_de_liste() {
        let mut teams = ranked();
        teams.insert(0, seed("n1", None, None));
        teams.insert(3, seed("n2", None, None));
        let identity = seed_preseason(&teams, |v| v).unwrap();
        assert_eq!(identity, ["d1a", "d1b", "d1c", "d2a", "d2b", "n1", "n2"]);
        let reversed = seed_preseason(&teams, |mut v| {
            v.reverse();
            v
        })
        .unwrap();
        assert_eq!(reversed, ["d1a", "d1b", "d1c", "d2a", "d2b", "n2", "n1"]);
    }

    #[test]
    fn sans_rang_apres_les_classees() {
        let teams =
            [seed("z", Some(1), None), seed("a", Some(1), None), seed("x", Some(1), Some(2)), seed("y", Some(1), Some(1))];
        assert_eq!(seed_preseason(&teams, |v| v).unwrap(), ["y", "x", "a", "z"]);
    }

    #[test]
    fn erreurs() {
        let dup = [seed("a", Some(1), Some(1)), seed("a", None, None)];
        assert_eq!(seed_preseason(&dup, |v| v), Err(SeedingError::DuplicateTeam));
        for bad in [seed("a", Some(0), Some(1)), seed("a", Some(1), Some(0)), seed("a", Some(1), Some(-1))] {
            assert_eq!(seed_preseason(&[bad], |v| v), Err(SeedingError::InvalidRank));
        }
    }

    #[test]
    fn format_suggere() {
        let rounds: Vec<_> = [0, 1, 2, 5, 8, 9].map(suggested_swiss_rounds).into();
        assert_eq!(rounds, [1, 1, 1, 3, 3, 4]);
        let mins: Vec<_> = [3, 4, 5].map(default_min_preseason_matches).into();
        assert_eq!(mins, [2, 2, 3]);
    }
}
