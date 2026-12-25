//! Playoffs d'une division : tableaux à 4, 6 ou 8 équipes, en élimination simple ou double (SPEC §6).
//!
//! Un tableau est une liste de cases ([`Slot`]) dont chaque côté vient d'une place de qualification ou du résultat d'une
//! autre case. Tout en découle : création des matchs, corrections refusées, arbre et classement final.

use crate::Side;
use crate::schedule::Pairing;

pub const PLAYOFF_SIZES: [usize; 3] = [4, 6, 8];

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PlayoffError {
    #[error("taille de tableau invalide (4, 6 ou 8)")]
    InvalidSize,
    #[error("pas assez d'équipes classées")]
    NotEnoughTeams,
    #[error("égalité non tranchée à la limite du top N")]
    UnresolvedTie,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayoffFormat {
    Single,
    SingleThirdPlace,
    Double,
    /// À 6 équipes, la 5e et la 6e commencent dans l'arbre perdant. Aux autres tailles : comme `Double`.
    DoubleLowSeeds,
}

impl PlayoffFormat {
    pub const ALL: [PlayoffFormat; 4] =
        [PlayoffFormat::Single, PlayoffFormat::SingleThirdPlace, PlayoffFormat::Double, PlayoffFormat::DoubleLowSeeds];

    pub fn code(self) -> &'static str {
        match self {
            PlayoffFormat::Single => "single",
            PlayoffFormat::SingleThirdPlace => "single_third_place",
            PlayoffFormat::Double => "double",
            PlayoffFormat::DoubleLowSeeds => "double_low_seeds",
        }
    }

    pub fn parse(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|f| f.code() == code)
    }

    pub fn is_double(self) -> bool {
        matches!(self, PlayoffFormat::Double | PlayoffFormat::DoubleLowSeeds)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayoffConfig {
    pub teams: usize,
    pub format: PlayoffFormat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Main,
    Losers,
    /// Finale, ou grande finale en élimination double.
    Final,
    ThirdPlace,
}

/// D'où vient une équipe. Les nombres sont des indices de cases, sauf `Seed` (place de qualification, 1 = première).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Seed(usize),
    Winner(usize),
    Loser(usize),
    /// Perdant le mieux classé de deux cases.
    BestLoser(usize, usize),
    /// L'autre.
    WorstLoser(usize, usize),
}

impl Source {
    fn depends_on(self, slot: usize) -> bool {
        match self {
            Source::Seed(_) => false,
            Source::Winner(s) | Source::Loser(s) => s == slot,
            Source::BestLoser(a, b) | Source::WorstLoser(a, b) => a == slot || b == slot,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slot {
    /// Tour, à partir de 1. Un tour par semaine.
    pub round: i32,
    /// Position dans le tour, les deux tableaux confondus.
    pub position: i32,
    pub part: Part,
    pub home: Source,
    pub away: Source,
}

/// Match d'une case ; `winner` absent tant qu'il n'est pas conclu.
#[derive(Debug, Clone)]
pub struct PlayoffMatch<T> {
    pub pairing: Pairing<T>,
    pub winner: Option<Side>,
}

impl<T: Clone> PlayoffMatch<T> {
    fn result(&self) -> Option<(T, T)> {
        let (home, away) = (self.pairing.home.clone(), self.pairing.away.clone());
        self.winner.map(|w| if w == Side::A { (home, away) } else { (away, home) })
    }
}

/// Parcours d'une équipe, pour le classement final.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayoffOutcome {
    Champion,
    Finalist,
    /// Attend ou joue le match pour la 3e place.
    PlaysThirdPlace,
    Third,
    Fourth,
    /// Éliminée dans cette case.
    Out(usize),
    InRace,
    NotQualified,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bracket {
    pub slots: Vec<Slot>,
    double: bool,
}

impl Bracket {
    pub fn new(config: PlayoffConfig) -> Result<Bracket, PlayoffError> {
        use Part::*;
        use Source::*;
        let mut b = Bracket { slots: vec![], double: config.format.is_double() };
        let low = config.teams == 6 && config.format == PlayoffFormat::DoubleLowSeeds;
        // Ordre de tableau : les équipes 1 et 2 ne peuvent se rencontrer qu'en finale du tableau.
        let first: Vec<usize> = match config.teams {
            6 if !low => vec![(4, 5), (3, 6)],
            4 | 6 => vec![(1, 4), (2, 3)],
            8 => vec![(1, 8), (4, 5), (2, 7), (3, 6)],
            _ => return Err(PlayoffError::InvalidSize),
        }
        .into_iter()
        .map(|(h, a)| b.add(1, Main, Seed(h), Seed(a)))
        .collect();
        let (semis, r) = match config.teams {
            6 if !low => ([b.add(2, Main, Seed(1), Winner(first[0])), b.add(2, Main, Seed(2), Winner(first[1]))], 2),
            8 => ([b.add(2, Main, Winner(first[0]), Winner(first[1])), b.add(2, Main, Winner(first[2]), Winner(first[3]))], 2),
            _ => ([first[0], first[1]], 1),
        };
        if !b.double {
            b.add(r + 1, Final, Winner(semis[0]), Winner(semis[1]));
            if config.format == PlayoffFormat::SingleThirdPlace {
                b.add(r + 1, ThirdPlace, Loser(semis[0]), Loser(semis[1]));
            }
            return Ok(b);
        }
        let main_final = b.add(r + 1, Main, Winner(semis[0]), Winner(semis[1]));
        // Les deux dernières rencontres avant la finale de l'arbre perdant sont croisées : pas de revanche immédiate.
        let pair = if low {
            let [s, t] = semis;
            Some((2, [(BestLoser(s, t), Seed(6)), (WorstLoser(s, t), Seed(5))]))
        } else if config.teams == 6 {
            Some((3, [(Loser(semis[0]), Loser(first[1])), (Loser(semis[1]), Loser(first[0]))]))
        } else if config.teams == 8 {
            let p = b.add(2, Losers, Loser(first[0]), Loser(first[1]));
            let q = b.add(2, Losers, Loser(first[2]), Loser(first[3]));
            Some((3, [(Loser(semis[1]), Winner(p)), (Loser(semis[0]), Winner(q))]))
        } else {
            None
        };
        let (last, r) = match pair {
            Some((r, sides)) => {
                let [x, y] = sides.map(|(h, a)| b.add(r, Losers, h, a));
                (b.add(r + 1, Losers, Winner(x), Winner(y)), r + 1)
            }
            None => (b.add(2, Losers, Loser(semis[0]), Loser(semis[1])), 2),
        };
        let losers_final = b.add(r + 1, Losers, Loser(main_final), Winner(last));
        b.add(r + 2, Final, Winner(main_final), Winner(losers_final));
        Ok(b)
    }

    fn add(&mut self, round: i32, part: Part, home: Source, away: Source) -> usize {
        let position = self.slots.iter().filter(|s| s.round == round).count() as i32;
        self.slots.push(Slot { round, position, part, home, away });
        self.slots.len() - 1
    }

    /// Nombre de tours, donc de semaines.
    pub fn rounds(&self) -> i32 {
        self.slots.iter().map(|s| s.round).max().unwrap_or(0)
    }

    pub fn is_double(&self) -> bool {
        self.double
    }

    pub fn find(&self, round: i32, position: i32) -> Option<usize> {
        self.slots.iter().position(|s| (s.round, s.position) == (round, position))
    }

    /// Cases dont une équipe dépend du résultat de `slot`.
    pub fn next(&self, slot: usize) -> impl Iterator<Item = usize> + '_ {
        (0..self.slots.len()).filter(move |&i| self.slots[i].home.depends_on(slot) || self.slots[i].away.depends_on(slot))
    }

    /// Équipe d'une source, `None` tant qu'elle n'est pas connue. `seeds` : qualifiées dans l'ordre ; `played` : un
    /// élément par case.
    pub fn team<T: Clone + PartialEq>(&self, source: Source, seeds: &[T], played: &[Option<PlayoffMatch<T>>]) -> Option<T> {
        let result = |s: usize| played.get(s)?.as_ref()?.result();
        match source {
            Source::Seed(n) => seeds.get(n - 1).cloned(),
            Source::Winner(s) => result(s).map(|r| r.0),
            Source::Loser(s) => result(s).map(|r| r.1),
            Source::BestLoser(a, b) | Source::WorstLoser(a, b) => {
                let (a, b) = (result(a)?.1, result(b)?.1);
                let seed = |t: &T| seeds.iter().position(|s| s == t);
                let a_first = seed(&a)? < seed(&b)?;
                Some(if a_first == matches!(source, Source::BestLoser(..)) { a } else { b })
            }
        }
    }

    /// Matchs à créer : cases sans match dont les deux équipes sont connues.
    pub fn to_create<T: Clone + PartialEq>(&self, seeds: &[T], played: &[Option<PlayoffMatch<T>>]) -> Vec<(usize, Pairing<T>)> {
        self.slots
            .iter()
            .enumerate()
            .filter(|(i, _)| played.get(*i).is_none_or(Option::is_none))
            .filter_map(|(i, s)| {
                Some((i, Pairing { home: self.team(s.home, seeds, played)?, away: self.team(s.away, seeds, played)? }))
            })
            .collect()
    }

    /// Titre du tour d'une case dans son tableau.
    pub fn title(&self, slot: usize) -> String {
        let s = &self.slots[slot];
        let mut rounds: Vec<i32> = self.slots.iter().filter(|x| x.part == s.part).map(|x| x.round).collect();
        let matches = rounds.iter().filter(|r| **r == s.round).count();
        rounds.dedup();
        let (index, left) = (rounds.iter().filter(|r| **r < s.round).count(), rounds.iter().filter(|r| **r > s.round).count());
        match (s.part, left) {
            (Part::Final, _) => if self.double { "Grande finale" } else { "Finale" }.into(),
            (Part::ThirdPlace, _) => "Match pour la 3e place".into(),
            (Part::Main, 0) if self.double => "Finale de l'arbre gagnant".into(),
            (Part::Losers, 0) => "Finale de l'arbre perdant".into(),
            (Part::Losers, _) => format!("Tour {}", index + 1),
            (Part::Main, _) if matches == 4 => "Quarts de finale".into(),
            (Part::Main, n) if n == usize::from(self.double) => "Demi-finales".into(),
            (Part::Main, _) => "Premier tour".into(),
        }
    }

    /// Classement de la division : les qualifiées selon leur parcours, à égalité selon la phase régulière, puis les autres
    /// dans l'ordre de la phase régulière. `regular` : (équipe, rang), dans l'ordre. Pendant les playoffs, les équipes
    /// encore en course passent devant.
    pub fn ranking<T: Clone + PartialEq>(
        &self,
        regular: &[(T, usize)],
        seeds: &[T],
        played: &[Option<PlayoffMatch<T>>],
    ) -> Vec<(T, usize, PlayoffOutcome)> {
        use PlayoffOutcome::*;
        let outcome = |team: &T| {
            let mut out = if seeds.contains(team) { InRace } else { NotQualified };
            // Une case suit toujours, dans la liste, celles dont elle dépend : le dernier résultat l'emporte.
            for (i, m) in played.iter().enumerate() {
                let Some(m) = m.as_ref().filter(|m| m.pairing.home == *team || m.pairing.away == *team) else { continue };
                if out == NotQualified {
                    out = InRace;
                }
                let Some((winner, _)) = m.result() else { continue };
                out = match (self.slots[i].part, winner == *team) {
                    (Part::Final, true) => Champion,
                    (Part::Final, false) => Finalist,
                    (Part::ThirdPlace, true) => Third,
                    (Part::ThirdPlace, false) => Fourth,
                    (_, true) => InRace,
                    (_, false) => match self.slots.iter().find(|s| s.uses_loser(i)).map(|s| s.part) {
                        Some(Part::ThirdPlace) => PlaysThirdPlace,
                        Some(_) => InRace,
                        None => Out(i),
                    },
                };
            }
            out
        };
        let key = |o: PlayoffOutcome| match o {
            Champion | InRace => 0,
            Finalist => 1,
            PlaysThirdPlace | Third => 2,
            Fourth => 3,
            Out(slot) => 4 + self.rounds() - self.slots[slot].round,
            NotQualified => i32::MAX,
        };
        let mut teams: Vec<(T, usize, PlayoffOutcome)> = regular.iter().map(|(t, r)| (t.clone(), *r, outcome(t))).collect();
        teams.sort_by_key(|t| key(t.2)); // stable : ordre de la phase régulière à égalité
        let mut previous = None;
        for (i, t) in teams.iter_mut().enumerate() {
            let shared = previous.filter(|(regular, _)| t.2 == NotQualified && *regular == t.1).map(|(_, rank)| rank);
            let rank = shared.unwrap_or(i + 1);
            previous = (t.2 == NotQualified).then_some((t.1, rank));
            t.1 = rank;
        }
        teams
    }
}

impl Slot {
    fn uses_loser(&self, slot: usize) -> bool {
        [self.home, self.away].into_iter().any(|s| s.depends_on(slot) && !matches!(s, Source::Winner(_)))
    }
}

/// Les N premières du classement ordonné `standings` (équipe, rang). Refus si une égalité n'est pas tranchée à la limite.
pub fn qualified<T: Clone>(standings: &[(T, usize)], n: usize) -> Result<Vec<T>, PlayoffError> {
    if standings.len() < n {
        return Err(PlayoffError::NotEnoughTeams);
    }
    if n > 0 && standings.get(n).is_some_and(|s| s.1 == standings[n - 1].1) {
        return Err(PlayoffError::UnresolvedTie);
    }
    Ok(standings[..n].iter().map(|s| s.0.clone()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use PlayoffFormat::*;

    type Played = Vec<Option<PlayoffMatch<usize>>>;

    fn bracket(teams: usize, format: PlayoffFormat) -> Bracket {
        Bracket::new(PlayoffConfig { teams, format }).unwrap()
    }

    /// Joue tout le tableau ; `a_wins(n)` : l'équipe de gauche gagne le n-ième match. Renvoie les matchs de chaque tour.
    fn play(b: &Bracket, teams: usize, a_wins: impl Fn(usize) -> bool) -> (Played, Vec<Vec<(usize, usize)>>) {
        let seeds: Vec<usize> = (1..=teams).collect();
        let mut played: Played = vec![None; b.slots.len()];
        let mut rounds = vec![vec![]; b.rounds() as usize];
        for round in 1..=b.rounds() {
            for (i, p) in b.to_create(&seeds, &played) {
                assert_eq!(b.slots[i].round, round, "un match se crée au plus tard au tour précédent");
                rounds[round as usize - 1].push((p.home, p.away));
                played[i] = Some(PlayoffMatch { pairing: p, winner: Some(if a_wins(i) { Side::A } else { Side::B }) });
            }
        }
        assert!(played.iter().all(Option::is_some));
        (played, rounds)
    }

    #[test]
    fn durees() {
        let weeks = |n| PlayoffFormat::ALL.map(|f| bracket(n, f).rounds());
        assert_eq!((weeks(4), weeks(6), weeks(8)), ([2, 2, 4, 4], [3, 3, 6, 5], [3, 3, 6, 6]));
        for teams in [0, 2, 3, 5, 7, 16] {
            assert_eq!(Bracket::new(PlayoffConfig { teams, format: Single }), Err(PlayoffError::InvalidSize));
        }
        assert!(PlayoffFormat::ALL.iter().all(|f| PlayoffFormat::parse(f.code()) == Some(*f)));
    }

    /// Le mieux classé gagne toujours : tableaux du ticket #264.
    #[test]
    fn tableaux_quand_les_mieux_classees_gagnent() {
        let best = |n, f| {
            let b = bracket(n, f);
            let seeds: Vec<usize> = (1..=n).collect();
            let mut played: Played = vec![None; b.slots.len()];
            let mut rounds = vec![vec![]; b.rounds() as usize];
            loop {
                let new = b.to_create(&seeds, &played);
                if new.is_empty() {
                    return rounds;
                }
                for (i, p) in new {
                    rounds[b.slots[i].round as usize - 1].push((p.home, p.away));
                    let winner = if p.home < p.away { Side::A } else { Side::B };
                    played[i] = Some(PlayoffMatch { pairing: p, winner: Some(winner) });
                }
            }
        };
        assert_eq!(best(4, Single), [vec![(1, 4), (2, 3)], vec![(1, 2)]]);
        assert_eq!(best(4, SingleThirdPlace), [vec![(1, 4), (2, 3)], vec![(1, 2), (4, 3)]]);
        assert_eq!(best(6, Single), [vec![(4, 5), (3, 6)], vec![(1, 4), (2, 3)], vec![(1, 2)]]);
        assert_eq!(best(8, Single)[0], [(1, 8), (4, 5), (2, 7), (3, 6)]);
        assert_eq!(best(4, Double), [vec![(1, 4), (2, 3)], vec![(1, 2), (4, 3)], vec![(2, 3)], vec![(1, 2)]]);
        assert_eq!(
            best(6, Double),
            [vec![(4, 5), (3, 6)], vec![(1, 4), (2, 3)], vec![(1, 2), (4, 6), (3, 5)], vec![(4, 3)], vec![(2, 3)], vec![(1, 2)]]
        );
        // La 6e contre le perdant le mieux classé de la semaine 1, la 5e contre l'autre.
        assert_eq!(
            best(6, DoubleLowSeeds),
            [vec![(1, 4), (2, 3)], vec![(1, 2), (3, 6), (4, 5)], vec![(3, 4)], vec![(2, 3)], vec![(1, 2)]]
        );
    }

    /// Toutes les issues possibles : un match par équipe et par semaine, nombre de défaites avant élimination, pas de
    /// revanche immédiate, classement complet.
    #[test]
    fn toutes_les_issues() {
        for (n, f) in PLAYOFF_SIZES.into_iter().flat_map(|n| PlayoffFormat::ALL.map(|f| (n, f))) {
            let b = bracket(n, f);
            let regular: Vec<(usize, usize)> = (1..=n + 2).map(|t| (t, t.min(n + 1))).collect();
            let seeds: Vec<usize> = (1..=n).collect();
            for bits in 0u32..1 << b.slots.len() {
                let (played, rounds) = play(&b, n, |i| bits >> i & 1 == 1);
                for (r, ms) in rounds.iter().enumerate() {
                    let mut teams: Vec<usize> = ms.iter().flat_map(|m| [m.0, m.1]).collect();
                    let count = teams.len();
                    teams.sort();
                    teams.dedup();
                    assert_eq!(teams.len(), count, "{n} {f:?} : deux matchs la même semaine");
                    let same = |x: &(usize, usize), y: &(usize, usize)| x == y || *x == (y.1, y.0);
                    // À 4 équipes et en fin de tableau, la revanche est inévitable.
                    if n > 4 && r > 0 && r + 2 < rounds.len() {
                        assert!(!ms.iter().any(|m| rounds[r - 1].iter().any(|p| same(m, p))), "{n} {f:?} : revanche immédiate");
                    }
                }
                let ranking = b.ranking(&regular, &seeds, &played);
                assert_eq!(ranking.iter().map(|r| r.1).collect::<Vec<_>>(), [(1..=n + 1).collect(), vec![n + 1]].concat());
                assert_eq!((ranking[0].2, ranking[1].2), (PlayoffOutcome::Champion, PlayoffOutcome::Finalist));
                assert!(ranking[n..].iter().all(|r| r.2 == PlayoffOutcome::NotQualified));
                if f.is_double() {
                    for (team, _, outcome) in &ranking[2..n] {
                        let losses = played.iter().flatten().filter(|m| m.result().unwrap().1 == *team).count();
                        let expected = if n == 6 && f == DoubleLowSeeds && *team > 4 { 1 } else { 2 };
                        assert_eq!(losses, expected, "{n} {f:?} équipe {team}");
                        assert!(matches!(outcome, PlayoffOutcome::Out(_)));
                    }
                }
            }
        }
    }

    #[test]
    fn classement_pendant_les_playoffs() {
        let b = bracket(4, SingleThirdPlace);
        let regular: Vec<(char, usize)> = "ABCDE".chars().zip(1..).collect();
        let seeds = ['A', 'B', 'C', 'D'];
        let m = |home, away, winner| Some(PlayoffMatch { pairing: Pairing { home, away }, winner });
        let order =
            |played: &[Option<PlayoffMatch<char>>]| b.ranking(&regular, &seeds, played).iter().map(|r| r.0).collect::<String>();
        assert_eq!(order(&[m('A', 'D', None), m('B', 'C', None), None, None]), "ABCDE");
        assert_eq!(order(&[m('A', 'D', Some(Side::B)), m('B', 'C', None), None, None]), "BCDAE");
        let semis = [m('A', 'D', Some(Side::B)), m('B', 'C', Some(Side::A))];
        assert_eq!(
            b.to_create(&seeds, &semis).iter().map(|x| (x.1.home, x.1.away)).collect::<Vec<_>>(),
            [('D', 'B'), ('A', 'C')]
        );
        let [s0, s1] = semis;
        assert_eq!(order(&[s0, s1, m('D', 'B', Some(Side::A)), m('A', 'C', Some(Side::B))]), "DBCAE");
        // Sans places enregistrées (playoffs repris) : les qualifiées sont celles qui ont un match.
        let imported =
            [m('A', 'E', Some(Side::A)), m('B', 'C', Some(Side::A)), m('A', 'B', Some(Side::B)), m('E', 'C', Some(Side::A))];
        assert_eq!(b.ranking(&regular, &[], &imported).iter().map(|r| r.0).collect::<String>(), "BAECD");
    }

    #[test]
    fn cases_suivantes_et_titres() {
        let b = bracket(6, DoubleLowSeeds);
        assert_eq!(b.next(0).collect::<Vec<_>>(), [2, 3, 4]);
        assert_eq!(b.next(b.slots.len() - 1).count(), 0);
        let titles = |n, f| {
            let b = bracket(n, f);
            (0..b.slots.len()).map(|i| b.title(i)).collect::<Vec<_>>()
        };
        assert_eq!(
            titles(6, SingleThirdPlace)[1..],
            ["Premier tour", "Demi-finales", "Demi-finales", "Finale", "Match pour la 3e place"]
        );
        let double = titles(8, Double);
        assert_eq!([&double[0], &double[4], &double[6]], ["Quarts de finale", "Demi-finales", "Finale de l'arbre gagnant"]);
        assert_eq!(double[7..], ["Tour 1", "Tour 1", "Tour 2", "Tour 2", "Tour 3", "Finale de l'arbre perdant", "Grande finale"]);
    }

    #[test]
    fn qualification() {
        let ranked = [("A", 1), ("B", 2), ("C", 2), ("D", 4), ("E", 4)];
        assert_eq!(qualified(&ranked, 3), Ok(vec!["A", "B", "C"]));
        assert_eq!(qualified(&ranked, 4), Err(PlayoffError::UnresolvedTie));
        assert_eq!(qualified(&ranked, 6), Err(PlayoffError::NotEnoughTeams));
    }
}
