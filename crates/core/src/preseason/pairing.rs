//! Matchs proposés d'une semaine : niveaux proches, sans revanche, repos à tour de rôle (SPEC §16).
//!
//! Un couplage exact (Edmonds) trouve le plus petit écart de zones pour lequel un appariement complet existe. Les
//! paires sont ensuite retenues par ordre de préférence, chacune seulement si le reste demeure appariable : une
//! préférence ne peut donc jamais élargir l'écart ni bloquer la semaine. Temps polynomial, même sans solution.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::hash::Hash;

#[derive(Debug, Clone)]
pub struct ProposalInput<T> {
    /// Classement **actuel**, du plus fort au plus faible.
    pub ranking: Vec<T>,
    /// Effectifs des divisions provisoires, de la plus haute à la plus basse. Appliqués à `ranking`, ils donnent les
    /// zones ; leur somme est l'effectif total. Une division vide est ignorée.
    pub division_sizes: Vec<usize>,
    /// Rencontres déjà faites ou prévues, proposées et libres, dans n'importe quel sens.
    pub met: Vec<(T, T)>,
    /// Un élément par repos déjà pris : une équipe y figure autant de fois qu'elle s'est reposée.
    ///
    /// Équipe arrivée en cours de pré-saison : l'appelant la crédite du nombre maximal de repos déjà pris par une
    /// autre équipe. Sans ce crédit, elle serait la seule candidate au repos dès son arrivée.
    pub rests: Vec<T>,
}

/// Raison d'un match proposé. Réservée au staff.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Intention {
    /// Même zone : « confirmer le niveau ».
    ConfirmLevel,
    /// Zones différentes, écart élargi compris : « tester la limite ».
    TestLimit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposedMatch<T> {
    /// L'équipe la mieux classée des deux.
    pub home: T,
    pub away: T,
    /// 0 = même zone, 1 = zones voisines, au-delà = écart élargi.
    pub zone_gap: usize,
}

impl<T> ProposedMatch<T> {
    pub fn intention(&self) -> Intention {
        if self.zone_gap == 0 { Intention::ConfirmLevel } else { Intention::TestLimit }
    }

    /// Écart élargi faute de solution stricte : à signaler au staff.
    pub fn is_widened(&self) -> bool {
        self.zone_gap > 1
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WeekProposal<T> {
    /// Dans l'ordre du classement de `home`.
    pub matches: Vec<ProposedMatch<T>>,
    /// Équipe au repos, si l'effectif est impair.
    pub rest: Option<T>,
    /// Second repos anticipé : `rest` s'est déjà plus reposée que d'autres, car aucun appariement n'existait en
    /// laissant une équipe moins reposée de côté. À signaler au staff.
    pub early_rest: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ProposalError {
    #[error("au moins 2 équipes requises")]
    TooFewTeams,
    #[error("identifiants d'équipe dupliqués")]
    DuplicateTeam,
    #[error("les effectifs des divisions ne correspondent pas au nombre d'équipes")]
    DivisionSizesMismatch,
    #[error("aucun appariement sans revanche")]
    NoValidPairing,
}

/// Propose les matchs d'une semaine. Déterministe.
///
/// - Écart maximal d'une zone, élargi du strict nécessaire si aucun appariement complet n'existe.
/// - Environ la moitié des matchs entre zones voisines, en commençant par les équipes les plus proches des limites ;
///   les autres opposent les plus proches au classement dans une même zone.
/// - Repos : parmi les équipes qui en ont eu le moins, la première par identifiant qui laisse un appariement possible à
///   l'écart minimal. Jamais par classement : l'équipe au repos est publique, elle ne doit rien dire de son niveau.
///   Si aucune ne convient, même en élargissant l'écart, on passe aux équipes qui en ont eu un peu plus, et ainsi de
///   suite. Le tour de repos prime donc sur l'écart : un écart élargi est préféré à un second repos anticipé.
/// - `NoValidPairing` seulement si aucun choix de repos ni aucun écart ne convient.
///
/// Les rencontres et repos d'équipes absentes du classement (retirées) sont ignorés.
// ponytail: en cas d'élargissement, l'écart maximal est minimal mais pas forcément le nombre de matchs élargis ;
// il faudrait un couplage pondéré, à envisager si le staff voit trop d'avertissements.
pub fn propose_week<T: Clone + Ord + Hash>(input: &ProposalInput<T>) -> Result<WeekProposal<T>, ProposalError> {
    let ranking = &input.ranking;
    let n = ranking.len();
    if n < 2 {
        return Err(ProposalError::TooFewTeams);
    }
    let index: HashMap<&T, usize> = ranking.iter().enumerate().map(|(i, t)| (t, i)).collect();
    if index.len() != n {
        return Err(ProposalError::DuplicateTeam);
    }
    if input.division_sizes.iter().try_fold(0usize, |sum, &s| sum.checked_add(s)) != Some(n) {
        return Err(ProposalError::DivisionSizesMismatch);
    }
    let sizes = input.division_sizes.iter().filter(|&&s| s > 0);
    let zone: Vec<usize> = sizes.enumerate().flat_map(|(z, &s)| std::iter::repeat_n(z, s)).collect();

    let met: HashSet<(usize, usize)> =
        input.met.iter().filter_map(|(a, b)| Some((*index.get(a)?, *index.get(b)?))).map(|(a, b)| (a.min(b), a.max(b))).collect();
    // Paires (a, b, écart) avec a < b, des plus proches au classement aux plus éloignées.
    let mut pairs: Vec<(usize, usize, usize)> = (0..n)
        .flat_map(|a| (a + 1..n).map(move |b| (a, b)))
        .filter(|p| !met.contains(p))
        .map(|(a, b)| (a, b, zone[b] - zone[a]))
        .collect();
    pairs.sort_by_key(|&(a, b, _)| (b - a, a));

    // Effectif impair : le repos est un sommet fictif `n`, relié aux équipes d'un même niveau de repos. On commence par
    // les moins reposées ; un effectif pair n'a qu'un niveau, sans repos.
    let mut count = vec![0usize; n];
    for &i in input.rests.iter().filter_map(|t| index.get(t)) {
        count[i] += 1;
    }
    let levels: BTreeSet<usize> = if n % 2 == 1 { count.iter().copied().collect() } else { BTreeSet::from([0]) };
    let (matching, max_gap, early_rest) = levels
        .iter()
        .enumerate()
        .find_map(|(k, &level)| {
            let mut can_rest: Vec<usize> = (0..n).filter(|&i| n % 2 == 1 && count[i] == level).collect();
            can_rest.sort_by_key(|&i| &ranking[i]);
            let (mut matching, max_gap) = narrowest_matching(n, &pairs, &can_rest)?;
            // La première par identifiant qui laisse un appariement possible.
            can_rest.iter().any(|&i| matching.fix(i, n));
            Some((matching, max_gap, k > 0))
        })
        .ok_or(ProposalError::NoValidPairing)?;

    // Les zones impaires imposent des matchs entre voisines en plus de ceux choisis ici : on essaie donc plusieurs
    // quotas, et on garde le résultat le moins élargi, puis le plus proche de la moitié.
    let by_distance = pairs.clone();
    pairs.sort_by_key(|p| p.2);
    let half = n / 2 / 2;
    let attempt = |quota: usize| {
        let mut m = matching.clone();
        let mut chosen = 0;
        for &(a, b, _) in by_distance.iter().filter(|p| p.2 == 1) {
            if chosen == quota {
                break;
            }
            chosen += usize::from(m.fix(a, b));
        }
        // Le reste : même zone d'abord, puis l'écart le plus faible possible.
        for &(a, b, _) in pairs.iter().filter(|p| p.2 <= max_gap) {
            m.fix(a, b);
        }
        m.mate
    };
    let score = |mate: &Vec<Option<usize>>| {
        let gaps = mate.iter().enumerate().filter_map(|(a, b)| b.filter(|&b| a < b && b < n).map(|b| zone[b] - zone[a]));
        let (widened, neighbours) = gaps.fold((0, 0), |(w, v), g| (w + usize::from(g > 1), v + usize::from(g == 1)));
        (widened, neighbours.abs_diff(half))
    };
    let mate = (0..=half).rev().map(attempt).min_by_key(score).expect("au moins un quota");

    let mut matches = vec![];
    let mut rest = None;
    for (a, b) in mate.iter().enumerate().filter_map(|(a, b)| b.filter(|&b| a < b).map(|b| (a, b))) {
        if b == n {
            rest = Some(ranking[a].clone());
        } else {
            matches.push(ProposedMatch { home: ranking[a].clone(), away: ranking[b].clone(), zone_gap: zone[b] - zone[a] });
        }
    }
    Ok(WeekProposal { matches, rest, early_rest })
}

/// Couplage complet de plus petit écart maximal, et cet écart ; une zone d'écart est toujours admise.
/// `can_rest` : équipes reliées au sommet fictif du repos (`n`), vide si l'effectif est pair.
fn narrowest_matching(n: usize, pairs: &[(usize, usize, usize)], can_rest: &[usize]) -> Option<(Matching, usize)> {
    let size = n + n % 2;
    let mut matching = Matching { adj: vec![vec![false; size]; size], mate: vec![None; size], fixed: vec![false; size] };
    for &i in can_rest {
        matching.connect(i, n);
    }
    let widest = pairs.iter().map(|p| p.2).max()?.max(1);
    (1..=widest).find_map(|max_gap| {
        for &(a, b, _) in pairs.iter().filter(|&&(.., gap)| gap == max_gap || (max_gap == 1 && gap == 0)) {
            matching.connect(a, b);
        }
        matching.complete().then(|| (matching.clone(), max_gap))
    })
}

/// Couplage dans un graphe quelconque (algorithme d'Edmonds).
#[derive(Clone)]
struct Matching {
    adj: Vec<Vec<bool>>,
    mate: Vec<Option<usize>>,
    /// Sommets dont la paire est définitive : retirés du graphe.
    fixed: Vec<bool>,
}

impl Matching {
    fn connect(&mut self, a: usize, b: usize) {
        self.adj[a][b] = true;
        self.adj[b][a] = true;
    }

    /// Augmente le couplage au maximum ; vrai s'il couvre tous les sommets.
    fn complete(&mut self) -> bool {
        for v in 0..self.mate.len() {
            if self.mate[v].is_none() {
                self.augment(v);
            }
        }
        self.mate.iter().all(Option::is_some)
    }

    /// Rend la paire (a, b) définitive si le reste demeure entièrement appariable ; sinon ne change rien.
    /// Le couplage courant doit être complet.
    fn fix(&mut self, a: usize, b: usize) -> bool {
        if self.fixed[a] || self.fixed[b] {
            return false;
        }
        let before = self.mate.clone();
        (self.fixed[a], self.fixed[b]) = (true, true);
        if before[a] == Some(b) {
            return true;
        }
        let (Some(x), Some(y)) = (before[a], before[b]) else { unreachable!("couplage complet") };
        (self.mate[a], self.mate[b]) = (Some(b), Some(a));
        (self.mate[x], self.mate[y]) = (None, None);
        // x et y sont les seuls sommets libres : une seule recherche suffit à trancher.
        if self.augment(x) {
            return true;
        }
        self.mate = before;
        (self.fixed[a], self.fixed[b]) = (false, false);
        false
    }

    /// Cherche en largeur un chemin augmentant depuis `root` (libre), en contractant les cycles impairs.
    fn augment(&mut self, root: usize) -> bool {
        let n = self.mate.len();
        let mut parent: Vec<Option<usize>> = vec![None; n];
        let mut base: Vec<usize> = (0..n).collect();
        let mut seen = vec![false; n];
        seen[root] = true;
        let mut queue = VecDeque::from([root]);
        while let Some(v) = queue.pop_front() {
            for to in 0..n {
                if !self.adj[v][to] || self.fixed[to] || base[v] == base[to] || self.mate[v] == Some(to) {
                    continue;
                }
                if to == root || self.mate[to].is_some_and(|m| parent[m].is_some()) {
                    // Cycle impair : ses sommets partagent désormais la même base.
                    let top = self.common_base(&base, &parent, v, to);
                    let mut in_cycle = vec![false; n];
                    for (mut x, mut child) in [(v, to), (to, v)] {
                        while base[x] != top {
                            let m = self.mate[x].expect("sommet extérieur couplé");
                            in_cycle[base[x]] = true;
                            in_cycle[base[m]] = true;
                            parent[x] = Some(child);
                            child = m;
                            x = parent[m].expect("sommet intérieur atteint");
                        }
                    }
                    for i in 0..n {
                        if in_cycle[base[i]] {
                            base[i] = top;
                            if !seen[i] {
                                seen[i] = true;
                                queue.push_back(i);
                            }
                        }
                    }
                } else if parent[to].is_none() {
                    parent[to] = Some(v);
                    let Some(m) = self.mate[to] else {
                        // Chemin augmentant : on inverse les paires jusqu'à la racine.
                        let mut end = Some(to);
                        while let Some(x) = end {
                            let p = parent[x].expect("chemin relié à la racine");
                            end = self.mate[p];
                            self.mate[x] = Some(p);
                            self.mate[p] = Some(x);
                        }
                        return true;
                    };
                    seen[m] = true;
                    queue.push_back(m);
                }
            }
        }
        false
    }

    /// Première base commune aux deux branches qui remontent de `a` et `b` vers la racine.
    fn common_base(&self, base: &[usize], parent: &[Option<usize>], a: usize, b: usize) -> usize {
        let up = |x: usize| self.mate[x].and_then(|m| parent[m]).map(|p| base[p]);
        let above_a: HashSet<usize> = std::iter::successors(Some(base[a]), |&x| up(x)).collect();
        std::iter::successors(Some(base[b]), |&x| up(x)).find(|x| above_a.contains(x)).expect("racine commune")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// Générateur minimal (xorshift) : des cas variés mais reproductibles.
    struct Rng(u64);
    impl Rng {
        fn below(&mut self, n: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % n as u64) as usize
        }
    }

    fn input(sizes: &[usize]) -> ProposalInput<usize> {
        let n = sizes.iter().sum();
        ProposalInput { ranking: (0..n).collect(), division_sizes: sizes.to_vec(), met: vec![], rests: vec![] }
    }

    fn pairs(w: &WeekProposal<usize>) -> Vec<(usize, usize)> {
        w.matches.iter().map(|m| (m.home, m.away)).collect()
    }

    /// Chaque équipe exactement une fois, aucune revanche.
    fn check(i: &ProposalInput<usize>, w: &WeekProposal<usize>) {
        let mut seen: Vec<usize> = pairs(w).into_iter().flat_map(|(a, b)| [a, b]).chain(w.rest).collect();
        seen.sort();
        let mut all = i.ranking.clone();
        all.sort();
        assert_eq!(seen, all);
        // Repos au plus bas niveau, sauf second repos anticipé signalé.
        let rests = |t: usize| i.rests.iter().filter(|&&r| r == t).count();
        let min = all.iter().map(|&t| rests(t)).min().unwrap();
        assert_eq!(w.early_rest, w.rest.is_some_and(|r| rests(r) > min));
        assert_eq!(w.rest.is_some(), all.len() % 2 == 1);
        for (a, b) in pairs(w) {
            assert!(!i.met.contains(&(a, b)) && !i.met.contains(&(b, a)), "revanche {a}-{b}");
        }
    }

    /// Plus petit écart maximal possible, par énumération complète. `None` = aucun appariement.
    fn brute(i: &ProposalInput<usize>, zone: &[usize], left: &[usize], can_rest: &[usize]) -> Option<usize> {
        let Some((&a, others)) = left.split_first() else { return Some(0) };
        let mut best = None::<usize>;
        let mut keep = |g: Option<usize>| best = best.into_iter().chain(g).min();
        if left.len() % 2 == 1 && can_rest.contains(&a) {
            keep(brute(i, zone, others, can_rest));
        }
        for &b in others {
            if !i.met.contains(&(a, b)) && !i.met.contains(&(b, a)) {
                let next: Vec<usize> = others.iter().copied().filter(|&x| x != b).collect();
                keep(brute(i, zone, &next, can_rest).map(|g| g.max(zone[b] - zone[a])));
            }
        }
        best
    }

    #[test]
    fn ecart_minimal_comme_l_enumeration_complete() {
        let mut rng = Rng(221);
        let (mut strict, mut widened, mut early, mut impossible) = (0, 0, 0, 0);
        for _ in 0..3000 {
            let sizes: Vec<usize> = (0..2 + rng.below(3)).map(|_| 1 + rng.below(3)).collect();
            let mut i = input(&sizes);
            let n = i.ranking.len();
            let density = rng.below(100);
            for a in 0..n {
                for b in a + 1..n {
                    if rng.below(100) < density {
                        i.met.push((b, a));
                    }
                }
                let rests = rng.below(4);
                i.rests.extend(std::iter::repeat_n(a, rests));
            }
            let zone: Vec<usize> = sizes.iter().enumerate().flat_map(|(z, &s)| vec![z; s]).collect();
            // Vraie règle : le plus bas niveau de repos qui admet un appariement, puis l'écart minimal à ce niveau.
            let count = |t: usize| i.rests.iter().filter(|&&r| r == t).count();
            let expected = (0..4).find_map(|level| {
                let can_rest: Vec<usize> = (0..n).filter(|&t| count(t) == level).collect();
                brute(&i, &zone, &i.ranking, &can_rest).map(|gap| (level, gap))
            });
            match propose_week(&i) {
                Ok(w) => {
                    check(&i, &w);
                    let (level, best) = expected.expect("appariement introuvable par énumération");
                    assert!(w.rest.is_none_or(|r| count(r) == level), "{i:?}");
                    let gap = w.matches.iter().map(|m| m.zone_gap).max().unwrap();
                    // 0 et 1 sont également stricts : la fonction n'a pas à préférer 0.
                    if best <= 1 {
                        assert!(gap <= 1, "{i:?}")
                    } else {
                        assert_eq!(gap, best, "{i:?}")
                    }
                    if gap > 1 {
                        widened += 1
                    } else {
                        strict += 1
                    }
                    early += usize::from(w.early_rest);
                }
                Err(e) => {
                    assert_eq!((e, expected), (ProposalError::NoValidPairing, None), "{i:?}");
                    impossible += 1;
                }
            }
        }
        println!("{strict} stricts, {widened} élargis, {early} repos anticipés, {impossible} impossibles");
        assert!(strict > 100 && widened > 100 && early > 100 && impossible > 100);
    }

    #[test]
    fn quatre_semaines_moitie_de_voisins_sans_revanche() {
        let (mut low, mut high) = (100, 0);
        for seed in 1..=200 {
            let mut rng = Rng(seed);
            let mut i = input(&[8, 7, 7, 7, 7]);
            let (mut neighbours, mut total) = (0, 0);
            for _ in 0..4 {
                let w = propose_week(&i).unwrap();
                check(&i, &w);
                assert!(w.matches.iter().all(|m| !m.is_widened()));
                neighbours += w.matches.iter().filter(|m| m.intention() == Intention::TestLimit).count();
                total += w.matches.len();
                i.met.extend(pairs(&w));
                // Rencontres libres, puis classement qui bouge après les résultats.
                for _ in 0..27 {
                    i.met.push((rng.below(36), rng.below(36)));
                }
                for _ in 0..20 {
                    let k = rng.below(35);
                    i.ranking.swap(k, k + 1);
                }
            }
            let share = 100 * neighbours / total;
            (low, high) = (low.min(share), high.max(share));
        }
        println!("part de matchs entre voisins : {low} % à {high} %");
        assert!(low >= 35 && high <= 65, "{low} % à {high} %");
    }

    #[test]
    fn voisin_privilegie_pres_d_une_limite() {
        let w = propose_week(&input(&[4, 4])).unwrap();
        assert_eq!(pairs(&w), [(0, 1), (2, 5), (3, 4), (6, 7)]);
        assert_eq!(w.matches[0].intention(), Intention::ConfirmLevel);
        assert_eq!(w.matches[2].intention(), Intention::TestLimit);
    }

    #[test]
    fn repos_a_tour_de_role() {
        // Second tour : toutes les équipes ont déjà un repos.
        for already in 0..=1 {
            let mut i = input(&[5, 5, 5]);
            i.rests = (0..15).flat_map(|t| vec![t; already]).collect();
            for _ in 0..8 {
                let w = propose_week(&i).unwrap();
                check(&i, &w);
                assert!(!w.early_rest);
                i.met.extend(pairs(&w));
                i.rests.extend(w.rest);
            }
        }
    }

    #[test]
    fn repos_sans_rapport_avec_le_classement() {
        let mut i = input(&[3, 4]);
        i.rests = vec![0];
        for k in 0..7 {
            i.ranking.rotate_left(k);
            assert_eq!(propose_week(&i).unwrap().rest, Some(1), "{:?}", i.ranking);
        }
    }

    #[test]
    fn second_repos_anticipe_plutot_que_semaine_vide() {
        let mut i = input(&[3]);
        i.met = vec![(0, 1), (0, 2)];
        i.rests = vec![0];
        let w = propose_week(&i).unwrap();
        assert_eq!((pairs(&w), w.rest, w.early_rest), (vec![(1, 2)], Some(0), true));
    }

    #[test]
    fn ecart_elargi_prefere_au_second_repos_anticipe() {
        // Seule 1 n'a pas eu de repos : 0 doit alors jouer 2, à deux zones d'écart.
        let mut i = input(&[1, 1, 1]);
        i.rests = vec![0, 2];
        let w = propose_week(&i).unwrap();
        assert_eq!((pairs(&w), w.rest, w.early_rest), (vec![(0, 2)], Some(1), false));
        assert!(w.matches[0].is_widened());
        assert_eq!(w.matches[0].intention(), Intention::TestLimit);
    }

    #[test]
    fn equipe_tardive_creditee_pas_seule_candidate_au_repos() {
        // 2 arrive en semaine 3 ; 5 et 6 se sont déjà reposées. Sans crédit, 2 serait la seule candidate ensuite.
        let mut i = input(&[4, 3]);
        i.rests = vec![5, 6, 2];
        assert_eq!(propose_week(&i).unwrap().rest, Some(0));
        // Tout le monde s'est reposé une fois : la tardive non créditée se repose d'office, la créditée non.
        i.rests = vec![0, 1, 3, 4, 5, 6];
        assert_eq!(propose_week(&i).unwrap().rest, Some(2));
        i.rests.push(2);
        assert_eq!(propose_week(&i).unwrap().rest, Some(0));
    }

    #[test]
    fn elargi_et_signale_seulement_si_necessaire() {
        let mut i = input(&[2, 2, 2]);
        i.met = vec![(0, 1), (0, 2), (0, 3)];
        let w = propose_week(&i).unwrap();
        check(&i, &w);
        assert_eq!(w.matches.iter().filter(|m| m.is_widened()).count(), 1);
        assert_eq!(w.matches[0].zone_gap, 2);
    }

    #[test]
    fn soixante_quatre_equipes_en_temps_borne() {
        let mut cases = vec![input(&[13, 13, 13, 13, 12]), input(&[1; 64]), input(&[13, 13, 13, 12, 12])];
        // Deux blocs impairs qui se sont tous rencontrés entre eux : aucun appariement, pire cas du retour arrière.
        let mut blocked = input(&[13, 13, 13, 13, 12]);
        blocked.met = (0..33).flat_map(|a| (33..64).map(move |b| (a, b))).collect();
        cases.push(blocked);
        // La première équipe n'a plus d'adversaire strict : élargissement obligatoire.
        let mut wide = input(&[13, 13, 13, 13, 12]);
        wide.met = (1..63).map(|b| (0, b)).collect();
        cases.push(wide);
        // Trois blocs impairs isolés et 63 niveaux de repos : tous sont essayés, sans solution.
        let mut levels = input(&[13, 13, 13, 12, 12]);
        levels.met = (0..63).flat_map(|a| (a + 1..63).map(move |b| (a, b))).filter(|(a, b)| a / 21 != b / 21).collect();
        levels.rests = (0..63).flat_map(|t| vec![t; t]).collect();
        cases.push(levels);
        let results: Vec<_> = cases
            .iter()
            .map(|i| {
                let start = Instant::now();
                let w = propose_week(i);
                let elapsed = start.elapsed();
                println!("{elapsed:?}");
                assert!(elapsed < Duration::from_secs(1), "{elapsed:?}");
                assert_eq!(w, propose_week(i), "résultat non déterministe");
                if let Ok(w) = &w {
                    check(i, w);
                }
                w
            })
            .collect();
        assert!(results[..3].iter().all(|w| w.as_ref().unwrap().matches.iter().all(|m| !m.is_widened())));
        assert_eq!(results[3], Err(ProposalError::NoValidPairing));
        assert_eq!(results[5], Err(ProposalError::NoValidPairing));
        assert_eq!(results[4].as_ref().unwrap().matches.iter().filter(|m| m.is_widened()).count(), 1);
    }

    #[test]
    fn entrees_invalides() {
        assert_eq!(propose_week(&input(&[1])), Err(ProposalError::TooFewTeams));
        let mut i = input(&[2, 2]);
        i.ranking[3] = 0;
        assert_eq!(propose_week(&i), Err(ProposalError::DuplicateTeam));
        let mut i = input(&[2, 2]);
        i.division_sizes = vec![2, 1];
        assert_eq!(propose_week(&i), Err(ProposalError::DivisionSizesMismatch));
        // Division vide et équipe retirée : ignorées.
        let mut i = input(&[2, 0, 2]);
        i.met = vec![(0, 1), (2, 3), (0, 99)];
        assert!(propose_week(&i).unwrap().matches.iter().all(|m| m.zone_gap == 1));
        let mut i = input(&[3]);
        i.rests = vec![99, 0];
        assert_eq!(propose_week(&i).unwrap().rest, Some(1));
    }
}
