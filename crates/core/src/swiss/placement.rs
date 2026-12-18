//! Proposition de placement en divisions à partir du classement suisse final.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;

use super::eligibility::EligibilityVerdict;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlacementStanding<T> {
    pub team_id: T,
    pub rank: usize,
    /// Matchs réellement joués (byes exclus).
    pub played: i32,
}

#[derive(Debug, Clone)]
pub struct PlacementInput<T> {
    /// Classement suisse final, ordonné par rang croissant.
    pub standings: Vec<PlacementStanding<T>>,
    /// Taille de chaque division, index 0 = D1.
    pub division_sizes: Vec<usize>,
    /// Verdict d'éligibilité par équipe. Absente = non inscrite.
    pub eligibility: HashMap<T, EligibilityVerdict>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlacementProposal<T> {
    pub divisions: Vec<Vec<T>>,
    /// Éligibles sans référence de niveau (aucun match joué) ou en surnombre.
    pub to_place: Vec<T>,
    pub ineligible: Vec<(T, String)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PlacementError {
    #[error("taille de division invalide (minimum 1)")]
    InvalidDivisionSize,
    #[error("identifiants d'équipe dupliqués")]
    DuplicateTeam,
}

/// Parcourt le classement : éligible avec match joué → première division non pleine ; éligible sans match, ou en
/// surnombre → `to_place` ; non éligible (ou absente de `eligibility`) → `ineligible`, sans consommer de place.
pub fn propose_placement<T: Clone + Eq + Hash>(input: &PlacementInput<T>) -> Result<PlacementProposal<T>, PlacementError> {
    if input.division_sizes.contains(&0) {
        return Err(PlacementError::InvalidDivisionSize);
    }
    if input.standings.iter().map(|s| &s.team_id).collect::<HashSet<_>>().len() != input.standings.len() {
        return Err(PlacementError::DuplicateTeam);
    }
    let mut out = PlacementProposal { divisions: vec![vec![]; input.division_sizes.len()], to_place: vec![], ineligible: vec![] };
    for s in &input.standings {
        match input.eligibility.get(&s.team_id) {
            Some(EligibilityVerdict::Eligible { .. }) if s.played >= 1 => {
                let free = out.divisions.iter_mut().zip(&input.division_sizes).find(|(d, size)| d.len() < **size);
                match free {
                    Some((d, _)) => d.push(s.team_id.clone()),
                    None => out.to_place.push(s.team_id.clone()),
                }
            }
            Some(EligibilityVerdict::Eligible { .. }) => out.to_place.push(s.team_id.clone()),
            Some(EligibilityVerdict::Ineligible { label, .. }) => out.ineligible.push((s.team_id.clone(), label.clone())),
            None => out.ineligible.push((s.team_id.clone(), "Non inscrite à la saison".into())),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::super::eligibility::IneligibleReason;
    use super::*;

    fn st(id: u32, played: i32) -> PlacementStanding<u32> {
        PlacementStanding { team_id: id, rank: id as usize, played }
    }

    fn input(n: u32, sizes: &[usize]) -> PlacementInput<u32> {
        PlacementInput {
            standings: (1..=n).map(|i| st(i, 3)).collect(),
            division_sizes: sizes.to_vec(),
            eligibility: (1..=n).map(|i| (i, EligibilityVerdict::Eligible { forced: false })).collect(),
        }
    }

    #[test]
    fn fills_divisions_in_order() {
        let p = propose_placement(&input(6, &[3, 3])).unwrap();
        assert_eq!(p.divisions, vec![vec![1, 2, 3], vec![4, 5, 6]]);
        assert!(p.to_place.is_empty() && p.ineligible.is_empty());
    }

    #[test]
    fn eligible_without_match_goes_to_place() {
        let mut i = input(4, &[2, 2]);
        i.standings[1].played = 0;
        let p = propose_placement(&i).unwrap();
        assert_eq!(p.divisions, vec![vec![1, 3], vec![4]]);
        assert_eq!(p.to_place, vec![2]);
    }

    #[test]
    fn ineligible_keeps_label_and_does_not_shift() {
        let mut i = input(4, &[2, 2]);
        i.eligibility.insert(
            2,
            EligibilityVerdict::Ineligible {
                reason: IneligibleReason::NotEnoughMatches,
                label: "1 match joué sur 3 requis".into(),
            },
        );
        let p = propose_placement(&i).unwrap();
        assert_eq!(p.divisions, vec![vec![1, 3], vec![4]]);
        assert_eq!(p.ineligible, vec![(2, "1 match joué sur 3 requis".to_string())]);
    }

    #[test]
    fn surplus_goes_to_place_in_rank_order() {
        let p = propose_placement(&input(8, &[3, 3])).unwrap();
        assert_eq!(p.to_place, vec![7, 8]);
    }

    #[test]
    fn partially_filled_division() {
        let p = propose_placement(&input(4, &[3, 3])).unwrap();
        assert_eq!(p.divisions, vec![vec![1, 2, 3], vec![4]]);
    }

    #[test]
    fn forced_eligible_with_one_match_is_placed() {
        let mut i = input(2, &[2]);
        i.standings[0].played = 1;
        i.eligibility.insert(1, EligibilityVerdict::Eligible { forced: true });
        assert_eq!(propose_placement(&i).unwrap().divisions, vec![vec![1, 2]]);
    }

    #[test]
    fn missing_from_eligibility_is_not_registered() {
        let mut i = input(2, &[2]);
        i.eligibility.remove(&1);
        let p = propose_placement(&i).unwrap();
        assert_eq!(p.ineligible, vec![(1, "Non inscrite à la saison".to_string())]);
        assert_eq!(p.divisions, vec![vec![2]]);
    }

    #[test]
    fn no_division_at_all_sends_everyone_to_place() {
        let p = propose_placement(&input(2, &[])).unwrap();
        assert!(p.divisions.is_empty());
        assert_eq!(p.to_place, vec![1, 2]);
    }

    #[test]
    fn errors() {
        assert_eq!(propose_placement(&input(2, &[0])), Err(PlacementError::InvalidDivisionSize));
        let mut i = input(2, &[2]);
        i.standings[1].team_id = 1;
        assert_eq!(propose_placement(&i), Err(PlacementError::DuplicateTeam));
    }
}
