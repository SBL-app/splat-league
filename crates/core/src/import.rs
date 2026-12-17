//! Import SplatNet 3 (SPEC §13) : identification des joueurs, association des parties aux manches, décision.

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::{Mode, Side, StageId, WINS_NEEDED};

/// Joueur tel que vu dans une partie importée : id npln stable et pseudo en jeu `nom#1234`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedPlayer {
    pub npln_id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatedName {
    pub name: String,
    pub valid_from: Timestamp,
}

/// Joueur du roster à la date du match, avec son historique daté de pseudos.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RosterPlayer {
    pub user_id: String,
    pub npln_id: Option<String>,
    pub names: Vec<DatedName>,
}

/// Identification réussie ; `bind_npln` : l'id npln de la partie est à rattacher au joueur.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identified {
    pub user_id: String,
    pub bind_npln: bool,
}

fn name_at(p: &RosterPlayer, at: Timestamp) -> Option<&str> {
    let mut current: Option<&DatedName> = None;
    for n in &p.names {
        if n.valid_from <= at && current.is_none_or(|c| n.valid_from >= c.valid_from) {
            current = Some(n);
        }
    }
    current.map(|n| n.name.as_str())
}

/// L'id npln fait foi s'il est connu. Sinon, un pseudo (en vigueur à la date de la partie) qui désigne un seul
/// joueur du roster encore sans id npln identifie ce joueur et rattache l'id npln. Sinon `None` : joueur non inscrit.
pub fn identify_player(p: &ImportedPlayer, roster: &[&RosterPlayer], at: Timestamp) -> Option<Identified> {
    if let Some(r) = roster.iter().find(|r| r.npln_id.as_deref() == Some(&p.npln_id)) {
        return Some(Identified { user_id: r.user_id.clone(), bind_npln: false });
    }
    let candidates: Vec<_> = roster.iter().filter(|r| r.npln_id.is_none() && name_at(r, at) == Some(&p.name)).collect();
    match candidates.as_slice() {
        [one] => Some(Identified { user_id: one.user_id.clone(), bind_npln: true }),
        _ => None,
    }
}

/// Manche attendue : mode imposé, carte imposée ou choisie en pick/ban (`None` = pas encore connue).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpectedGame {
    pub number: i32,
    pub mode: Mode,
    pub stage: Option<StageId>,
}

/// Partie privée importée, normalisée : deux équipes de 4 et l'index de l'équipe gagnante.
/// Format JSON conservé en base (`imported_battles.battle`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedBattle {
    pub id: String,
    pub played_at: Timestamp,
    pub mode: Mode,
    pub stage: StageId,
    pub teams: [Vec<ImportedPlayer>; 2],
    /// 0 ou 1.
    pub winner: u8,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BySide<T> {
    pub a: T,
    pub b: T,
}

impl<T> BySide<T> {
    pub fn get(&self, s: Side) -> &T {
        match s {
            Side::A => &self.a,
            Side::B => &self.b,
        }
    }
    pub fn get_mut(&mut self, s: Side) -> &mut T {
        match s {
            Side::A => &mut self.a,
            Side::B => &mut self.b,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssociatedGame {
    pub number: i32,
    pub battle_id: String,
    pub mode: Mode,
    pub stage: StageId,
    pub winner: Side,
    /// Joueurs identifiés de chaque côté (les non inscrits n'y figurent pas).
    pub composition: BySide<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Unregistered {
    pub game_number: i32,
    pub side: Side,
    pub player: ImportedPlayer,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NplnBinding {
    pub user_id: String,
    pub npln_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Association {
    pub games: Vec<AssociatedGame>,
    pub unregistered: Vec<Unregistered>,
    pub npln_bindings: Vec<NplnBinding>,
    /// Un vainqueur à 4 manches est associé.
    pub complete: bool,
}

impl Association {
    /// Victoires par côté sur les manches comptées.
    pub fn wins(&self) -> MatchScore {
        let count = |s| self.games.iter().filter(|g| g.number >= 1 && g.winner == s).count() as i32;
        MatchScore { a: count(Side::A), b: count(Side::B) }
    }
}

/// Associe les parties importées aux manches du match, dans l'ordre chronologique.
/// Une partie est associée à la prochaine manche attendue si son mode et sa carte correspondent et si chaque équipe
/// compte au moins un joueur reconnu du roster correspondant ; sinon elle est ignorée (partie d'entraînement).
/// `forced` (sélection staff) : toutes les parties fournies sont prises dans l'ordre (la manche 0 seulement si le
/// mode correspond). S'arrête dès qu'une équipe a gagné 4 manches comptées (la manche 0 ne compte pas).
pub fn associate_games(
    expected: &[ExpectedGame],
    rosters: &BySide<Vec<RosterPlayer>>,
    battles: &[ImportedBattle],
    forced: bool,
) -> Association {
    // Copie locale : un id npln rattaché dans une manche sert à identifier les manches suivantes.
    let mut rosters = rosters.clone();
    let mut out = Association::default();
    let mut wins = BySide { a: 0, b: 0 };
    let mut battles: Vec<&ImportedBattle> = battles.iter().collect();
    battles.sort_by_key(|b| b.played_at);

    let fits = |b: &ImportedBattle, g: Option<&ExpectedGame>| {
        g.is_some_and(|g| b.mode == g.mode && (forced || g.stage.as_ref().is_none_or(|s| *s == b.stage)))
    };
    let mut pos = 0;

    for b in battles {
        if out.complete {
            break;
        }
        // Manche 0 sans partie correspondante (non jouée, ou non sélectionnée par le staff) : on passe aux manches comptées.
        if let Some(g0) = expected.get(pos).filter(|g| g.number == 0) {
            let skip = if forced { b.mode != g0.mode } else { !fits(b, Some(g0)) && fits(b, expected.get(pos + 1)) };
            if skip {
                pos += 1;
            }
        }
        let Some(next) = expected.get(pos) else { break };
        if !forced && !fits(b, Some(next)) {
            continue;
        }

        // Identification sur les deux rosters : un pseudo porté des deux côtés reste ambigu.
        let identify = |rosters: &BySide<Vec<RosterPlayer>>, p: &ImportedPlayer, side: Side| {
            let both: Vec<&RosterPlayer> = rosters.a.iter().chain(rosters.b.iter()).collect();
            identify_player(p, &both, b.played_at).filter(|id| rosters.get(side).iter().any(|r| r.user_id == id.user_id))
        };
        let known = |team: &[ImportedPlayer], side| team.iter().filter(|p| identify(&rosters, p, side).is_some()).count();
        let [t0, t1] = &b.teams;
        let t0_is_a = known(t0, Side::A) + known(t1, Side::B) >= known(t0, Side::B) + known(t1, Side::A);
        let teams = if t0_is_a { BySide { a: t0, b: t1 } } else { BySide { a: t1, b: t0 } };
        if !forced && (known(teams.a, Side::A) == 0 || known(teams.b, Side::B) == 0) {
            continue;
        }

        let mut composition = BySide::<Vec<String>>::default();
        for side in [Side::A, Side::B] {
            for p in teams.get(side).iter() {
                let Some(id) = identify(&rosters, p, side) else {
                    out.unregistered.push(Unregistered { game_number: next.number, side, player: p.clone() });
                    continue;
                };
                composition.get_mut(side).push(id.user_id.clone());
                if id.bind_npln {
                    let r = rosters.get_mut(side).iter_mut().find(|r| r.user_id == id.user_id).unwrap();
                    r.npln_id = Some(p.npln_id.clone());
                    out.npln_bindings.push(NplnBinding { user_id: id.user_id, npln_id: p.npln_id.clone() });
                }
            }
        }

        let winner = if (b.winner == 0) == t0_is_a { Side::A } else { Side::B };
        pos += 1;
        out.games.push(AssociatedGame {
            number: next.number,
            battle_id: b.id.clone(),
            mode: b.mode,
            stage: b.stage.clone(),
            winner,
            composition,
        });
        if next.number >= 1 {
            *wins.get_mut(winner) += 1;
            if *wins.get(winner) == WINS_NEEDED {
                out.complete = true;
            }
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MatchScore {
    pub a: i32,
    pub b: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportDecision {
    Validate,
    ValidateDivergent,
    DisputeUnregistered,
    DisputeImports,
}

/// Sort d'un résultat importé complet. Joueur non inscrit ou second import divergent → litige staff.
/// Score saisi à la main divergent → l'import fait foi, validation avec notification capitaines + staff.
pub fn decide_import(
    imported: MatchScore,
    manual: Option<MatchScore>,
    other_import: Option<MatchScore>,
    has_unregistered: bool,
) -> ImportDecision {
    if has_unregistered {
        return ImportDecision::DisputeUnregistered;
    }
    if other_import.is_some_and(|o| o != imported) {
        return ImportDecision::DisputeImports;
    }
    if manual.is_some_and(|m| m != imported) {
        return ImportDecision::ValidateDivergent;
    }
    ImportDecision::Validate
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::SignedDuration;

    fn ts(s: &str) -> Timestamp {
        s.parse().unwrap()
    }

    mod identify {
        use super::*;

        fn player(user: &str, npln: Option<&str>, names: &[(&str, &str)]) -> RosterPlayer {
            RosterPlayer {
                user_id: user.into(),
                npln_id: npln.map(Into::into),
                names: names.iter().map(|(n, d)| DatedName { name: n.to_string(), valid_from: ts(d) }).collect(),
            }
        }
        fn seen(npln: &str, name: &str) -> ImportedPlayer {
            ImportedPlayer { npln_id: npln.into(), name: name.into() }
        }
        const AT: &str = "2027-01-06T20:00:00Z";
        const BEFORE: &str = "2027-01-01T00:00:00Z";
        const AFTER: &str = "2027-01-10T00:00:00Z";
        fn id(u: &str, bind: bool) -> Option<Identified> {
            Some(Identified { user_id: u.into(), bind_npln: bind })
        }
        fn run(p: ImportedPlayer, roster: &[RosterPlayer]) -> Option<Identified> {
            identify_player(&p, &roster.iter().collect::<Vec<_>>(), ts(AT))
        }

        #[test]
        fn npln_fait_foi() {
            let r = [player("u1", Some("n1"), &[("Ancien#1", BEFORE)]), player("u2", None, &[("Nouveau#1", BEFORE)])];
            assert_eq!(run(seen("n1", "Nouveau#1"), &r), id("u1", false));
        }
        #[test]
        fn pseudo_sans_ambiguite() {
            let r = [player("u1", None, &[("Squid#1", BEFORE)]), player("u2", None, &[("Octo#2", BEFORE)])];
            assert_eq!(run(seen("n2", "Octo#2"), &r), id("u2", true));
        }
        #[test]
        fn pseudo_date() {
            let r = [player("u1", None, &[("Vieux#1", BEFORE), ("Futur#1", AFTER)])];
            assert_eq!(run(seen("n1", "Vieux#1"), &r), id("u1", true));
            assert_eq!(run(seen("n1", "Futur#1"), &r), None);
        }
        #[test]
        fn ambigu_rattache_ou_inconnu() {
            let r = [player("u1", None, &[("Same#1", BEFORE)]), player("u2", None, &[("Same#1", BEFORE)])];
            assert_eq!(run(seen("n3", "Same#1"), &r), None);
            assert_eq!(run(seen("n9", "Squid#1"), &[player("u1", Some("n1"), &[("Squid#1", BEFORE)])]), None);
            assert_eq!(run(seen("n9", "X#9"), &[player("u1", None, &[("Squid#1", BEFORE)])]), None);
        }
    }

    #[test]
    fn decision() {
        use ImportDecision::*;
        let s = |a, b| MatchScore { a, b };
        assert_eq!(decide_import(s(4, 2), None, None, false), Validate);
        assert_eq!(decide_import(s(4, 2), Some(s(4, 2)), None, false), Validate);
        assert_eq!(decide_import(s(4, 2), Some(s(2, 4)), None, false), ValidateDivergent);
        assert_eq!(decide_import(s(4, 2), None, Some(s(4, 3)), false), DisputeImports);
        assert_eq!(decide_import(s(4, 2), Some(s(4, 2)), Some(s(4, 2)), false), Validate);
        assert_eq!(decide_import(s(4, 2), None, Some(s(4, 3)), true), DisputeUnregistered);
    }

    mod associate {
        use super::*;
        use Mode::*;
        use std::cell::Cell;

        fn roster(prefix: &str, n: usize) -> Vec<RosterPlayer> {
            (1..=n)
                .map(|i| RosterPlayer {
                    user_id: format!("{prefix}{i}"),
                    npln_id: None,
                    names: vec![DatedName { name: format!("{prefix}{i}#0"), valid_from: ts("2027-01-01T00:00:00Z") }],
                })
                .collect()
        }
        fn rosters() -> BySide<Vec<RosterPlayer>> {
            BySide { a: roster("a", 5), b: roster("b", 4) }
        }
        fn seen(ids: &[&str]) -> Vec<ImportedPlayer> {
            ids.iter().map(|id| ImportedPlayer { npln_id: format!("n-{id}"), name: format!("{id}#0") }).collect()
        }
        fn a4() -> Vec<ImportedPlayer> {
            seen(&["a1", "a2", "a3", "a4"])
        }
        fn b4() -> Vec<ImportedPlayer> {
            seen(&["b1", "b2", "b3", "b4"])
        }
        /// Fabrique de parties : chaque appel avance de 8 minutes, id `bt<minute>`.
        struct Clock(Cell<i64>);
        impl Clock {
            fn new() -> Self {
                Clock(Cell::new(0))
            }
            fn battle(&self, mode: Mode, stage: &str, teams: [Vec<ImportedPlayer>; 2], winner: u8) -> ImportedBattle {
                let id = format!("bt{}", self.0.get());
                self.0.set(self.0.get() + 8);
                ImportedBattle {
                    id,
                    played_at: ts("2027-01-06T20:00:00Z") + SignedDuration::from_mins(self.0.get()),
                    mode,
                    stage: stage.into(),
                    teams,
                    winner,
                }
            }
        }
        const STAGES: [&str; 7] = ["s1", "s2", "s3", "s4", "s5", "s6", "s7"];
        fn imposed() -> Vec<ExpectedGame> {
            STAGES
                .iter()
                .enumerate()
                .map(|(i, s)| ExpectedGame { number: i as i32 + 1, mode: SZ, stage: Some(s.to_string()) })
                .collect()
        }
        fn ids(v: &[&str]) -> Vec<String> {
            v.iter().map(|s| s.to_string()).collect()
        }

        #[test]
        fn match_complet() {
            let c = Clock::new();
            let battles: Vec<_> =
                [0, 1, 0, 1, 0, 0].iter().enumerate().map(|(i, w)| c.battle(SZ, STAGES[i], [b4(), a4()], *w)).collect();
            let r = associate_games(&imposed(), &rosters(), &battles, false);
            assert!(r.complete);
            let got: Vec<_> = r.games.iter().map(|g| (g.number, g.battle_id.as_str(), g.winner)).collect();
            use Side::*;
            assert_eq!(got, [(1, "bt0", B), (2, "bt8", A), (3, "bt16", B), (4, "bt24", A), (5, "bt32", B), (6, "bt40", B)]);
            assert_eq!(r.games[0].composition, BySide { a: ids(&["a1", "a2", "a3", "a4"]), b: ids(&["b1", "b2", "b3", "b4"]) });
            assert!(r.unregistered.is_empty());
            assert_eq!(r.npln_bindings.len(), 8);
            assert!(r.npln_bindings.contains(&NplnBinding { user_id: "a1".into(), npln_id: "n-a1".into() }));
        }

        #[test]
        fn entrainement_ignore() {
            let c = Clock::new();
            let strangers = seen(&["x1", "x2", "x3", "x4"]);
            let battles = vec![
                c.battle(SZ, "s1", [a4(), b4()], 0),
                c.battle(SZ, "s9", [a4(), b4()], 1),
                c.battle(SZ, "s2", [a4(), strangers], 1),
                c.battle(SZ, "s2", [a4(), b4()], 0),
                c.battle(SZ, "s3", [a4(), b4()], 0),
                c.battle(SZ, "s4", [a4(), b4()], 0),
            ];
            let r = associate_games(&imposed(), &rosters(), &battles, false);
            assert_eq!(r.games.iter().map(|g| g.battle_id.as_str()).collect::<Vec<_>>(), ["bt0", "bt24", "bt32", "bt40"]);
            assert!(r.complete);
            assert!(r.unregistered.is_empty());
        }

        #[test]
        fn changement_de_joueur() {
            let c = Clock::new();
            let battles =
                vec![c.battle(SZ, "s1", [a4(), b4()], 0), c.battle(SZ, "s2", [seen(&["a1", "a2", "a3", "a5"]), b4()], 0)];
            let r = associate_games(&imposed(), &rosters(), &battles, false);
            assert_eq!(r.games[0].composition.a, ids(&["a1", "a2", "a3", "a4"]));
            assert_eq!(r.games[1].composition.a, ids(&["a1", "a2", "a3", "a5"]));
            assert!(!r.complete);
        }

        #[test]
        fn non_inscrit() {
            let c = Clock::new();
            let intrus = ImportedPlayer { npln_id: "n-zz".into(), name: "Intrus#9".into() };
            let mut team_a = seen(&["a1", "a2", "a3"]);
            team_a.push(intrus.clone());
            let r = associate_games(&imposed(), &rosters(), &[c.battle(SZ, "s1", [b4(), team_a], 1)], false);
            assert_eq!(r.games[0].composition.a, ids(&["a1", "a2", "a3"]));
            assert_eq!(r.unregistered, [Unregistered { game_number: 1, side: Side::A, player: intrus }]);
        }

        #[test]
        fn joueur_adverse_dans_l_equipe() {
            let c = Clock::new();
            let battle = c.battle(SZ, "s1", [seen(&["a1", "a2", "a3", "b4"]), seen(&["b1", "b2", "b3", "a4"])], 0);
            let r = associate_games(&imposed(), &rosters(), &[battle], false);
            let got: Vec<_> = r.unregistered.iter().map(|u| (u.side, u.player.name.as_str())).collect();
            assert_eq!(got, [(Side::A, "b4#0"), (Side::B, "a4#0")]);
        }

        #[test]
        fn manche_zero_et_pickban() {
            let c = Clock::new();
            let mut expected = vec![ExpectedGame { number: 0, mode: TW, stage: Some("s0".into()) }];
            expected.extend([SZ, RM, SZ, TC].iter().enumerate().map(|(i, m)| ExpectedGame {
                number: i as i32 + 1,
                mode: *m,
                stage: None,
            }));
            let battles = vec![
                c.battle(TW, "s0", [a4(), b4()], 1),
                c.battle(SZ, "s1", [a4(), b4()], 0),
                c.battle(RM, "s2", [a4(), b4()], 0),
                c.battle(SZ, "s3", [a4(), b4()], 0),
                c.battle(TC, "s4", [a4(), b4()], 0),
            ];
            let r = associate_games(&expected, &rosters(), &battles, false);
            use Side::*;
            assert_eq!(
                r.games.iter().map(|g| (g.number, g.winner)).collect::<Vec<_>>(),
                [(0, B), (1, A), (2, A), (3, A), (4, A)]
            );
            assert!(r.complete);
        }

        #[test]
        fn arret_a_quatre_et_ordre_chronologique() {
            let c = Clock::new();
            let battles: Vec<_> = STAGES[..5].iter().map(|s| c.battle(SZ, s, [a4(), b4()], 0)).collect();
            assert_eq!(associate_games(&imposed(), &rosters(), &battles, false).games.len(), 4);

            let c = Clock::new();
            let mut battles = vec![c.battle(SZ, "s1", [a4(), b4()], 0), c.battle(SZ, "s2", [a4(), b4()], 1)];
            battles.reverse();
            let r = associate_games(&imposed(), &rosters(), &battles, false);
            assert_eq!(r.games.iter().map(|g| g.number).collect::<Vec<_>>(), [1, 2]);
        }

        #[test]
        fn force_par_le_staff() {
            let c = Clock::new();
            let r = associate_games(&imposed(), &rosters(), &[c.battle(RM, "s9", [a4(), b4()], 0)], true);
            let got: Vec<_> = r.games.iter().map(|g| (g.number, g.battle_id.as_str(), g.mode, g.stage.as_str())).collect();
            assert_eq!(got, [(1, "bt0", RM, "s9")]);

            let c = Clock::new();
            let mut expected = vec![ExpectedGame { number: 0, mode: TW, stage: Some("s0".into()) }];
            expected.extend(imposed());
            let r = associate_games(&expected, &rosters(), &[c.battle(SZ, "s9", [a4(), b4()], 0)], true);
            assert_eq!(r.games.iter().map(|g| g.number).collect::<Vec<_>>(), [1]);
        }

        #[test]
        fn manche_zero_absente() {
            let c = Clock::new();
            let mut expected = vec![ExpectedGame { number: 0, mode: TW, stage: Some("s0".into()) }];
            expected.extend(imposed());
            let battles = vec![c.battle(SZ, "s1", [a4(), b4()], 0), c.battle(SZ, "s2", [a4(), b4()], 0)];
            let r = associate_games(&expected, &rosters(), &battles, false);
            assert_eq!(r.games.iter().map(|g| g.number).collect::<Vec<_>>(), [1, 2]);
        }

        #[test]
        fn pseudo_porte_par_un_adversaire() {
            let c = Clock::new();
            let mut clash = rosters();
            clash.b.insert(
                0,
                RosterPlayer {
                    user_id: "bx".into(),
                    npln_id: None,
                    names: vec![DatedName { name: "a4#0".into(), valid_from: ts("2027-01-01T00:00:00Z") }],
                },
            );
            let r = associate_games(&imposed(), &clash, &[c.battle(SZ, "s1", [a4(), b4()], 0)], false);
            assert_eq!(r.unregistered.iter().map(|u| u.player.name.as_str()).collect::<Vec<_>>(), ["a4#0"]);
            assert!(!r.npln_bindings.iter().any(|b| b.user_id == "a4"));
        }
    }
}
