//! Calendrier round-robin simple (SPEC §6).

use std::collections::HashSet;
use std::hash::Hash;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pairing<T> {
    pub home: T,
    pub away: T,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Round<T> {
    pub pairings: Vec<Pairing<T>>,
    pub bye: Option<T>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ScheduleError {
    #[error("au moins 2 équipes requises")]
    NotEnoughTeams,
    #[error("identifiants d'équipe dupliqués")]
    DuplicateTeams,
}

/// Méthode du cercle (polygone) : n pair → pivot = dernière équipe ; n impair → le pivot est un fantôme
/// (son adversaire est exempt). Ronde r : les équipes i, j < m (m = N-1) se rencontrent si i + j ≡ r (mod m),
/// i = j rencontre le pivot. Domicile = j dans les (m-1)/2 résidus qui suivent i : chaque équipe est
/// exactement équilibrée hors pivot, le pivot alterne par ronde → |domicile − extérieur| ≤ 1 (0 si n impair).
pub fn generate_round_robin<T: Clone + Eq + Hash>(team_ids: &[T]) -> Result<Vec<Round<T>>, ScheduleError> {
    if team_ids.len() < 2 {
        return Err(ScheduleError::NotEnoughTeams);
    }
    if team_ids.iter().collect::<HashSet<_>>().len() != team_ids.len() {
        return Err(ScheduleError::DuplicateTeams);
    }
    let size = team_ids.len() + team_ids.len() % 2;
    let m = size - 1;
    let id = |k: usize| team_ids.get(k).cloned(); // k >= n → fantôme

    Ok((0..m)
        .map(|r| {
            let mut pairings = vec![];
            let mut bye = None;
            for i in 0..m {
                let j = (r + m - i) % m;
                let (home, away) = if i == j {
                    if r % 2 == 0 { (id(i), id(m)) } else { (id(m), id(i)) }
                } else if i < j {
                    if (j - i) % m <= (m - 1) / 2 { (id(i), id(j)) } else { (id(j), id(i)) }
                } else {
                    continue;
                };
                match (home, away) {
                    (Some(home), Some(away)) => pairings.push(Pairing { home, away }),
                    (h, a) => bye = h.or(a),
                }
            }
            Round { pairings, bye }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn teams(n: usize) -> Vec<String> {
        (0..n).map(|i| format!("t{i}")).collect()
    }
    fn key(p: &Pairing<String>) -> (String, String) {
        if p.home < p.away { (p.home.clone(), p.away.clone()) } else { (p.away.clone(), p.home.clone()) }
    }

    #[test]
    fn quatre_equipes() {
        let rounds = generate_round_robin(&teams(4)).unwrap();
        assert_eq!(rounds.len(), 3);
        for r in &rounds {
            assert_eq!(r.pairings.len(), 2);
            assert!(r.bye.is_none());
        }
        let pairs: HashSet<_> = rounds.iter().flat_map(|r| r.pairings.iter().map(key)).collect();
        assert_eq!(pairs.len(), 6);
    }

    #[test]
    fn cinq_equipes_une_exemption_chacune() {
        let rounds = generate_round_robin(&teams(5)).unwrap();
        assert_eq!(rounds.len(), 5);
        let mut byes: Vec<_> = rounds.iter().map(|r| r.bye.clone().unwrap()).collect();
        byes.sort();
        assert_eq!(byes, teams(5));
        let pairs: HashSet<_> = rounds.iter().flat_map(|r| r.pairings.iter().map(key)).collect();
        assert_eq!(pairs.len(), 10);
    }

    #[test]
    fn deux_equipes() {
        let rounds = generate_round_robin(&["a", "b"]).unwrap();
        assert_eq!(rounds.len(), 1);
        assert_eq!(rounds[0].pairings.len(), 1);
    }

    #[test]
    fn proprietes_n_2_a_12() {
        for n in 2..=12 {
            let rounds = generate_round_robin(&teams(n)).unwrap();
            for r in &rounds {
                let mut seen: Vec<_> = r.pairings.iter().flat_map(|p| [p.home.clone(), p.away.clone()]).collect();
                seen.extend(r.bye.clone());
                assert_eq!(seen.iter().collect::<HashSet<_>>().len(), seen.len());
                assert_eq!(seen.len(), n);
            }
            let pairs: Vec<_> = rounds.iter().flat_map(|r| r.pairings.iter().map(key)).collect();
            assert_eq!(pairs.len(), n * (n - 1) / 2);
            assert_eq!(pairs.iter().collect::<HashSet<_>>().len(), pairs.len());
            let mut diff: HashMap<String, i32> = HashMap::new();
            for p in rounds.iter().flat_map(|r| &r.pairings) {
                *diff.entry(p.home.clone()).or_default() += 1;
                *diff.entry(p.away.clone()).or_default() -= 1;
            }
            assert!(diff.values().all(|d| d.abs() <= 1), "n={n}");
        }
    }

    #[test]
    fn erreurs() {
        assert_eq!(generate_round_robin(&["a"]), Err(ScheduleError::NotEnoughTeams));
        assert_eq!(generate_round_robin(&["a", "a"]), Err(ScheduleError::DuplicateTeams));
    }
}
