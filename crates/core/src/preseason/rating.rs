//! Elo de pré-saison, recalculé sur tous les matchs (SPEC §16, ADR 0004 « Calcul »).
//!
//! Maximum a posteriori d'un modèle de Bradley-Terry sur les manches : l'Elo de chaque équipe est attiré vers son
//! point de départ, donné par le premier seeding. Le postérieur est strictement concave : l'optimum est unique.

use std::collections::{BTreeMap, HashMap};
use std::hash::Hash;

use crate::WINS_NEEDED;
use crate::standings::{MatchKind, PlayedMatch};

// Réglage initial de l'ADR 0004, à revoir sur les données réelles.
/// Écart-type de l'Elo autour du point de départ.
const PRIOR_STD_DEV: f64 = 130.0;
/// Écart de départ entre deux places consécutives du premier seeding.
const SEED_STEP: f64 = 22.0;
/// Poids d'une manche : aplatit la courbe Elo usuelle.
const GAME_SCALE: f64 = 0.45;
/// Pente de la courbe logistique, par point d'Elo.
const SLOPE: f64 = GAME_SCALE * std::f64::consts::LN_10 / 400.0;

/// Écart de divisions provisoires à partir duquel un résultat attendu de la favorite est ignoré.
const LOPSIDED_DIVISION_GAP: usize = 2;

/// Milieu du premier seeding. Convention d'affichage, sans effet sur le classement.
const MEAN_ELO: f64 = 1500.0;

/// Arrêt quand plus aucun Elo ne bouge de plus que ça, très en dessous de l'arrondi final.
const TOLERANCE: f64 = 1e-8;
/// Garde-fou : la convergence est quadratique, quelques itérations suffisent.
const MAX_ITERATIONS: usize = 100;
/// L'Elo est arrondi au millionième : en dessous, deux équipes sont à égalité.
const ELO_PARTS: f64 = 1e6;

#[derive(Debug, Clone, PartialEq)]
pub struct TeamRating<T> {
    pub team_id: T,
    pub elo: f64,
    /// Place au classement prévu (premier seeding), 1 = première.
    pub seed: usize,
    /// Place au classement actuel, 1 = première. Jamais partagée : à Elo égal, `seed` départage.
    pub rank: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RatingError {
    #[error("identifiants d'équipe dupliqués dans le premier seeding")]
    DuplicateTeams,
    #[error("équipe absente du premier seeding")]
    UnknownTeam,
    #[error("match d'une équipe contre elle-même")]
    SelfMatch,
    #[error("score impossible en Bo7 : {0}-{1}")]
    InvalidScore(i32, i32),
    #[error("les effectifs des divisions ne correspondent pas au nombre d'équipes")]
    DivisionSizesMismatch,
    #[error("le calcul de l'Elo n'a pas convergé")]
    NoConvergence,
}

/// Elo de chaque équipe, dans l'ordre du classement actuel. `seeding` : premier seeding, meilleure équipe d'abord.
/// Seuls les matchs `MatchKind::Preseason` comptent ; leur ordre est sans effet.
///
/// `division_sizes` : effectifs des divisions provisoires du premier seeding, de la plus haute à la plus basse ; leur
/// somme est l'effectif total. Une division vide est ignorée.
///
/// À deux divisions d'écart ou plus, un match où la favorite fait au moins aussi bien que prévu est ignoré : battre
/// une équipe beaucoup plus faible ne rapporte rien. Les autres résultats comptent entièrement.
pub fn compute_ratings<T: Clone + Eq + Hash>(
    seeding: &[T],
    division_sizes: &[usize],
    matches: &[PlayedMatch<T>],
) -> Result<Vec<TeamRating<T>>, RatingError> {
    let seeds = seed_index(seeding)?;
    let teams = seeding.len();
    if division_sizes.iter().try_fold(0usize, |sum, &s| sum.checked_add(s)) != Some(teams) {
        return Err(RatingError::DivisionSizesMismatch);
    }
    let sizes = division_sizes.iter().filter(|&&s| s > 0);
    let division: Vec<usize> = sizes.enumerate().flat_map(|(d, &s)| std::iter::repeat_n(d, s)).collect();
    // Manches cumulées par paire (la mieux classée d'abord). Entiers et ordre fixe : le calcul flottant qui suit est
    // identique au bit près quel que soit l'ordre des matchs.
    let mut games: BTreeMap<(usize, usize), (i64, i64)> = BTreeMap::new();
    for m in matches.iter().filter(|m| m.kind == MatchKind::Preseason) {
        let (a, b) = check_match(&seeds, m)?;
        let (pair, won, lost) = if a < b { ((a, b), m.score_a, m.score_b) } else { ((b, a), m.score_b, m.score_a) };
        // Part attendue d'après les points de départ, donc fixe : le calcul reste concave et indépendant de l'ordre.
        let expected = win_probability(start_elo(teams, pair.0) - start_elo(teams, pair.1));
        let lopsided = division[pair.1] - division[pair.0] >= LOPSIDED_DIVISION_GAP;
        if lopsided && f64::from(won) / f64::from(won + lost) >= expected {
            continue;
        }
        let total = games.entry(pair).or_default();
        total.0 += i64::from(won);
        total.1 += i64::from(lost);
    }

    let elos = most_likely_elos(teams, &games, MAX_ITERATIONS)?;
    let ranked = ranking(&elos).into_iter().enumerate();
    Ok(ranked.map(|(i, t)| TeamRating { team_id: seeding[t].clone(), elo: elos[t], seed: t + 1, rank: i + 1 }).collect())
}

/// Indices dans `matches` des résultats inattendus de l'équipe, d'après le premier seeding : victoire contre une
/// équipe prévue au-dessus, défaite contre une équipe prévue en dessous.
pub fn unexpected_results<T: Eq + Hash>(
    seeding: &[T],
    matches: &[PlayedMatch<T>],
    team_id: &T,
) -> Result<Vec<usize>, RatingError> {
    let seeds = seed_index(seeding)?;
    let team = *seeds.get(team_id).ok_or(RatingError::UnknownTeam)?;
    let mut unexpected = vec![];
    for (i, m) in matches.iter().enumerate().filter(|(_, m)| m.kind == MatchKind::Preseason) {
        let (a, b) = check_match(&seeds, m)?;
        let a_won = m.score_a > m.score_b;
        // Inattendu pour l'une des équipes = inattendu pour l'autre : la moins bien classée a gagné.
        if (a == team || b == team) && a_won == (a > b) {
            unexpected.push(i);
        }
    }
    Ok(unexpected)
}

fn seed_index<T: Eq + Hash>(seeding: &[T]) -> Result<HashMap<&T, usize>, RatingError> {
    let seeds: HashMap<&T, usize> = seeding.iter().enumerate().map(|(i, t)| (t, i)).collect();
    if seeds.len() == seeding.len() { Ok(seeds) } else { Err(RatingError::DuplicateTeams) }
}

/// Places (à partir de 0) des deux équipes d'un match valide.
fn check_match<T: Eq + Hash>(seeds: &HashMap<&T, usize>, m: &PlayedMatch<T>) -> Result<(usize, usize), RatingError> {
    let a = *seeds.get(&m.team_a).ok_or(RatingError::UnknownTeam)?;
    let b = *seeds.get(&m.team_b).ok_or(RatingError::UnknownTeam)?;
    if a == b {
        return Err(RatingError::SelfMatch);
    }
    let (winner, loser) = (m.score_a.max(m.score_b), m.score_a.min(m.score_b));
    if winner != WINS_NEEDED || !(0..WINS_NEEDED).contains(&loser) {
        return Err(RatingError::InvalidScore(m.score_a, m.score_b));
    }
    Ok((a, b))
}

/// Équipes par Elo décroissant. Tri stable : à Elo égal, l'ordre du premier seeding est conservé.
fn ranking(elos: &[f64]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..elos.len()).collect();
    order.sort_by(|&a, &b| elos[b].total_cmp(&elos[a]));
    order
}

/// Point de départ d'une équipe, selon sa place (à partir de 0) dans le premier seeding.
fn start_elo(teams: usize, place: usize) -> f64 {
    MEAN_ELO + SEED_STEP * ((teams as f64 - 1.0) / 2.0 - place as f64)
}

/// Probabilité de gagner une manche avec cet écart d'Elo.
fn win_probability(elo_gap: f64) -> f64 {
    1.0 / (1.0 + (-SLOPE * elo_gap).exp())
}

/// Optimum du postérieur par la méthode de Newton. `games` : manches gagnées et perdues par la première équipe.
fn most_likely_elos(
    teams: usize,
    games: &BTreeMap<(usize, usize), (i64, i64)>,
    max_iterations: usize,
) -> Result<Vec<f64>, RatingError> {
    let prior_weight = 1.0 / (PRIOR_STD_DEV * PRIOR_STD_DEV);
    let start: Vec<f64> = (0..teams).map(|i| start_elo(teams, i)).collect();
    let mut elos = start.clone();
    for _ in 0..max_iterations {
        let mut gradient: Vec<f64> = elos.iter().zip(&start).map(|(elo, s)| (s - elo) * prior_weight).collect();
        // Opposé de la hessienne : symétrique, définie positive grâce à l'attraction vers le départ.
        let mut curvature = vec![vec![0.0; teams]; teams];
        for (i, row) in curvature.iter_mut().enumerate() {
            row[i] = prior_weight;
        }
        for (&(a, b), &(won, lost)) in games {
            let played = (won + lost) as f64;
            let p = win_probability(elos[a] - elos[b]);
            let pull = SLOPE * (won as f64 - played * p);
            gradient[a] += pull;
            gradient[b] -= pull;
            let weight = SLOPE * SLOPE * played * p * (1.0 - p);
            curvature[a][a] += weight;
            curvature[b][b] += weight;
            curvature[a][b] -= weight;
            curvature[b][a] -= weight;
        }
        let step = solve(curvature, gradient);
        // Loin de l'optimum, un pas entier peut le dépasser : on limite `x = SLOPE × variation d'écart` à 1. La dérivée
        // de p(1-p) étant bornée par p(1-p), la courbure le long du pas croît au plus comme e^x. Le gain du postérieur
        // vaut donc au moins (1 - (e - 2)) × damping × (gradient · step), positif tant que l'optimum n'est pas atteint.
        let max = step.iter().copied().fold(0.0, f64::max);
        let min = step.iter().copied().fold(0.0, f64::min);
        let damping = (1.0 / (SLOPE * (max - min))).min(1.0);
        for (elo, s) in elos.iter_mut().zip(&step) {
            *elo += damping * s;
        }
        if max.max(-min) < TOLERANCE {
            return Ok(elos.iter().map(|elo| (elo * ELO_PARTS).round() / ELO_PARTS).collect());
        }
    }
    Err(RatingError::NoConvergence)
}

/// Résout `matrix × x = rhs` par élimination de Gauss, sans pivot : `matrix` est symétrique définie positive.
/// Coût cubique en nombre d'équipes, négligeable pour quelques dizaines.
fn solve(mut matrix: Vec<Vec<f64>>, mut rhs: Vec<f64>) -> Vec<f64> {
    let n = rhs.len();
    for k in 0..n {
        let (done, below) = matrix.split_at_mut(k + 1);
        let pivot = &done[k];
        for (offset, row) in below.iter_mut().enumerate() {
            let factor = row[k] / pivot[k];
            for (x, p) in row[k..].iter_mut().zip(&pivot[k..]) {
                *x -= factor * p;
            }
            rhs[k + 1 + offset] -= factor * rhs[k];
        }
    }
    for k in (0..n).rev() {
        let known: f64 = (k + 1..n).map(|j| matrix[k][j] * rhs[j]).sum();
        rhs[k] = (rhs[k] - known) / matrix[k][k];
    }
    rhs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn played(team_a: usize, team_b: usize, score_a: i32, score_b: i32) -> PlayedMatch<usize> {
        PlayedMatch { kind: MatchKind::Preseason, team_a, team_b, score_a, score_b }
    }

    /// Équipes 1..=n, dans l'ordre du premier seeding.
    fn seeding(n: usize) -> Vec<usize> {
        (1..=n).collect()
    }

    fn ratings(n: usize, matches: &[PlayedMatch<usize>]) -> Vec<TeamRating<usize>> {
        compute_ratings(&seeding(n), &[n], matches).unwrap()
    }

    /// 36 équipes en divisions de 6, 8, 8, 7 et 7.
    fn ratings_in_divisions(matches: &[PlayedMatch<usize>]) -> Vec<TeamRating<usize>> {
        compute_ratings(&seeding(36), &[6, 8, 8, 7, 7], matches).unwrap()
    }

    fn by_seed(rows: &[TeamRating<usize>], seed: usize) -> &TeamRating<usize> {
        rows.iter().find(|r| r.seed == seed).unwrap()
    }

    fn elo(n: usize, matches: &[PlayedMatch<usize>], team: usize) -> f64 {
        ratings(n, matches).iter().find(|r| r.team_id == team).unwrap().elo
    }

    /// 200 matchs pseudo-aléatoires mais reproductibles entre `n` équipes.
    fn many_matches(n: usize) -> Vec<PlayedMatch<usize>> {
        let mut state = 7_usize;
        let mut next = |bound: usize| {
            state = (state * 1_103_515_245 + 12_345) % (1 << 31);
            (state >> 8) % bound
        };
        (0..200)
            .map(|_| {
                let a = next(n);
                let b = (a + 1 + next(n - 1)) % n;
                let lost = next(4) as i32;
                if next(2) == 0 { played(a + 1, b + 1, 4, lost) } else { played(a + 1, b + 1, lost, 4) }
            })
            .collect()
    }

    #[test]
    fn without_match_keeps_the_first_seeding() {
        let rows = compute_ratings(&["C", "A", "B"], &[3], &[]).unwrap();
        assert_eq!(
            rows.iter().map(|r| (r.team_id, r.elo, r.seed, r.rank)).collect::<Vec<_>>(),
            [("C", 1522.0, 1, 1), ("A", 1500.0, 2, 2), ("B", 1478.0, 3, 3),]
        );
        assert_eq!(compute_ratings::<usize>(&[], &[], &[]), Ok(vec![]));
    }

    #[test]
    fn match_order_and_sides_do_not_matter() {
        for compute in [|m: &[_]| ratings(36, m), ratings_in_divisions] {
            let mut matches = many_matches(36);
            let expected = compute(&matches);
            for shift in [1, 37, 123] {
                matches.rotate_left(shift);
                assert_eq!(compute(&matches), expected);
            }
            matches.reverse();
            let swapped: Vec<_> = matches.iter().map(|m| played(m.team_b, m.team_a, m.score_b, m.score_a)).collect();
            assert_eq!(compute(&swapped), expected);
        }
    }

    /// À l'optimum, l'attraction vers le départ compense exactement les manches gagnées de plus que prévu.
    #[test]
    fn result_is_the_optimum() {
        let blowouts = vec![played(1, 36, 0, 4); 2_000];
        for matches in [many_matches(36), blowouts] {
            let rows = ratings(36, &matches);
            let elos: HashMap<usize, f64> = rows.iter().map(|r| (r.team_id, r.elo)).collect();
            for r in &rows {
                let surplus: f64 = matches
                    .iter()
                    .map(|m| {
                        let p = 1.0 / (1.0 + 10_f64.powf(-0.45 * (elos[&m.team_a] - elos[&m.team_b]) / 400.0));
                        let surplus_a = f64::from(m.score_a) - f64::from(m.score_a + m.score_b) * p;
                        if m.team_a == r.team_id {
                            surplus_a
                        } else if m.team_b == r.team_id {
                            -surplus_a
                        } else {
                            0.0
                        }
                    })
                    .sum();
                let start = 1500.0 + 22.0 * (18.5 - r.seed as f64);
                let expected = start + 130.0 * 130.0 * 0.45 * 10_f64.ln() / 400.0 * surplus;
                assert!((r.elo - expected).abs() < 1e-3, "équipe {} : {} au lieu de {expected}", r.team_id, r.elo);
            }
        }
    }

    #[test]
    fn a_clear_win_is_worth_more_than_a_close_one() {
        let clear = elo(10, &[played(6, 4, 4, 0)], 6);
        let close = elo(10, &[played(6, 4, 4, 3)], 6);
        assert!(clear > close && close > elo(10, &[], 6));
    }

    #[test]
    fn a_close_loss_against_a_much_stronger_team_raises_the_elo() {
        assert!(elo(36, &[played(1, 36, 4, 3)], 36) > elo(36, &[], 36));
    }

    #[test]
    fn a_win_loses_value_when_the_beaten_team_keeps_losing() {
        let win = played(6, 4, 4, 2);
        let then_loses = [win.clone(), played(4, 5, 0, 4), played(4, 7, 1, 4), played(4, 8, 0, 4)];
        assert!(elo(10, &then_loses, 6) < elo(10, &[win], 6));
    }

    #[test]
    fn beating_a_far_weaker_team_changes_nothing() {
        // D3 contre D5, autant de fois que l'on veut.
        assert_eq!(ratings_in_divisions(&vec![played(18, 36, 4, 0); 50]), ratings_in_divisions(&[]));
        // Contre les 10 dernières, seules les trois équipes de D4 comptent.
        let last_ten: Vec<_> = (27..=36).map(|t| played(18, t, 4, 0)).collect();
        let rows = ratings_in_divisions(&last_ten);
        assert_eq!(rows, ratings_in_divisions(&last_ten[..3]));
        assert!(by_seed(&rows, 18).elo > by_seed(&ratings_in_divisions(&[]), 18).elo);
    }

    #[test]
    fn far_weaker_team_doing_better_than_expected_counts() {
        let before = ratings_in_divisions(&[]);
        for m in [played(18, 36, 4, 3), played(18, 36, 0, 4)] {
            let after = ratings_in_divisions(std::slice::from_ref(&m));
            assert_eq!(after, ratings(36, &[m]), "le match compte entièrement");
            assert!(by_seed(&after, 18).elo < by_seed(&before, 18).elo);
            assert!(by_seed(&after, 36).elo > by_seed(&before, 36).elo);
        }
    }

    /// Effet de seuil voulu (ADR 0004) : une victoire moins nette que prévu fait baisser la favorite.
    #[test]
    fn favourite_keeps_its_elo_at_4_1_and_drops_at_4_2() {
        let before = ratings_in_divisions(&[]);
        assert_eq!(ratings_in_divisions(&[played(1, 15, 4, 1)]), before);
        assert!(by_seed(&ratings_in_divisions(&[played(1, 15, 4, 2)]), 1).elo < by_seed(&before, 1).elo);
    }

    /// Dans de petites divisions, 4-3 peut déjà dépasser la part attendue de la favorite.
    #[test]
    fn lopsided_rule_depends_on_the_expected_share() {
        let compute = |m| compute_ratings(&seeding(6), &[2, 2, 2], &[m]).unwrap();
        assert_eq!(compute(played(1, 5, 4, 3)), ratings(6, &[]));
        assert_ne!(compute(played(1, 5, 3, 4)), ratings(6, &[]));
        assert_ne!(compute(played(1, 4, 4, 0)), ratings(6, &[]), "une seule division d'écart");
        let with_empty_division = compute_ratings(&seeding(6), &[2, 0, 4], &[played(1, 5, 4, 0)]).unwrap();
        assert_eq!(with_empty_division, ratings(6, &[played(1, 5, 4, 0)]), "une division vide ne creuse pas l'écart");
    }

    #[test]
    fn reports_a_missing_convergence() {
        let games = BTreeMap::from([((0, 1), (0, 4))]);
        assert_eq!(most_likely_elos(2, &games, 1), Err(RatingError::NoConvergence));
        assert!(most_likely_elos(2, &games, MAX_ITERATIONS).is_ok());
    }

    /// À l'échelle du tri seulement : les points de départ diffèrent tous, donc `compute_ratings` ne donne une égalité
    /// que par coïncidence d'arrondi. Un tel cas cesserait d'en être un au moindre réglage des constantes.
    #[test]
    fn equal_elo_follows_the_first_seeding() {
        assert_eq!(ranking(&[1500.0, 1510.0, 1500.0, 1510.0]), [1, 3, 0, 2]);
    }

    #[test]
    fn unexpected_results_are_upsets_on_either_side() {
        let matches = [
            played(3, 1, 4, 3), // victoire contre mieux classé
            played(3, 4, 4, 0),
            played(2, 3, 4, 0),
            played(5, 3, 4, 2), // défaite contre moins bien classé
            played(5, 1, 4, 0), // inattendu, mais pour d'autres équipes
            PlayedMatch { kind: MatchKind::Regular, ..played(3, 1, 4, 0) },
        ];
        assert_eq!(unexpected_results(&seeding(5), &matches, &3), Ok(vec![0, 3]));
        assert_eq!(unexpected_results(&seeding(5), &matches, &2), Ok(vec![]));
        assert_eq!(unexpected_results(&seeding(5), &matches, &9), Err(RatingError::UnknownTeam));
    }

    #[test]
    fn only_preseason_matches_count() {
        let regular = PlayedMatch { kind: MatchKind::Regular, ..played(3, 1, 4, 0) };
        assert_eq!(ratings(3, &[regular]), ratings(3, &[]));
    }

    #[test]
    fn rejects_invalid_input() {
        assert_eq!(compute_ratings(&[1, 2, 1], &[3], &[]), Err(RatingError::DuplicateTeams));
        for sizes in [&[][..], &[2], &[2, 2], &[usize::MAX, 4]] {
            assert_eq!(compute_ratings(&seeding(3), sizes, &[]), Err(RatingError::DivisionSizesMismatch));
        }
        for (m, error) in [
            (played(1, 9, 4, 0), RatingError::UnknownTeam),
            (played(1, 1, 4, 0), RatingError::SelfMatch),
            (played(1, 2, 3, 2), RatingError::InvalidScore(3, 2)),
            (played(1, 2, 4, 4), RatingError::InvalidScore(4, 4)),
            (played(1, 2, 5, 0), RatingError::InvalidScore(5, 0)),
            (played(1, 2, 4, -1), RatingError::InvalidScore(4, -1)),
        ] {
            assert_eq!(compute_ratings(&seeding(3), &[3], std::slice::from_ref(&m)), Err(error.clone()));
            assert_eq!(unexpected_results(&seeding(3), &[m], &1), Err(error));
        }
    }
}
