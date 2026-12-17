//! Machine à états du pick/ban (SPEC §9). Fonctions pures : chaque action renvoie un nouvel état.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{Game, Mode, Side, StageId, WINS_NEEDED};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PickBanConfig {
    pub game0_stage: StageId,
    pub game0_mode: Mode,
    /// Mode des manches 1..7.
    pub modes: Vec<Mode>,
    pub pools: BTreeMap<Mode, Vec<StageId>>,
    pub bans_per_turn: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Phase {
    AwaitingResult { game: i32, stage: StageId },
    Ban { game: i32, by: Side, remaining: u32 },
    Pick { game: i32, by: Side },
    Done { winner: Side },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PickBanState {
    pub config: PickBanConfig,
    pub games: Vec<Game>,
    pub bans: Vec<StageId>,
    pub phase: Phase,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Result { winner: Side },
    Ban { by: Side, stage: StageId },
    Pick { by: Side, stage: StageId },
    Timeout,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PickBanError {
    #[error("action hors phase")]
    WrongPhase,
    #[error("ce n'est pas à ce camp d'agir")]
    WrongSide,
    #[error("carte indisponible")]
    StageUnavailable,
    #[error("ce ban viderait la liste")]
    BanWouldEmptyPool,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConfigError {
    #[error("PickBanConfig.modes doit avoir 7 entrées, reçu {0}")]
    ModesLength(usize),
    #[error("PickBanConfig : liste de cartes vide pour le mode {0}")]
    EmptyPool(Mode),
}

pub fn start(config: PickBanConfig) -> Result<PickBanState, ConfigError> {
    if config.modes.len() != 7 {
        return Err(ConfigError::ModesLength(config.modes.len()));
    }
    for m in &config.modes {
        if config.pools.get(m).is_none_or(|p| p.is_empty()) {
            return Err(ConfigError::EmptyPool(*m));
        }
    }
    let stage = config.game0_stage.clone();
    Ok(PickBanState { config, games: vec![], bans: vec![], phase: Phase::AwaitingResult { game: 0, stage } })
}

/// Cartes jouables pour le ban/pick en cours : ni bannies ni déjà jouées dans le match ; si toutes ont été jouées,
/// les cartes jouées redeviennent disponibles.
pub fn available_stages(state: &PickBanState) -> Vec<StageId> {
    let game = match &state.phase {
        Phase::Ban { game, .. } | Phase::Pick { game, .. } => *game,
        _ => return vec![],
    };
    let pool = &state.config.pools[&state.config.modes[(game - 1) as usize]];
    let not_banned = |s: &&StageId| !state.bans.contains(s);
    let unplayed: Vec<StageId> =
        pool.iter().filter(not_banned).filter(|s| !state.games.iter().any(|g| &g.stage == *s)).cloned().collect();
    if unplayed.is_empty() { pool.iter().filter(not_banned).cloned().collect() } else { unplayed }
}

fn to_pick(mut state: PickBanState) -> PickBanState {
    if let Phase::Ban { game, by, .. } = state.phase {
        state.phase = Phase::Pick { game, by: by.other() };
    }
    state
}

/// Phase de ban avec ≤ 1 carte disponible : plus rien à bannir, on passe directement au pick.
fn skip_bans_if_dead_end(state: PickBanState) -> PickBanState {
    if matches!(state.phase, Phase::Ban { .. }) && available_stages(&state).len() <= 1 { to_pick(state) } else { state }
}

/// `rng` renvoie un flottant dans [0, 1) ; il ne sert qu'au tirage d'une carte après délai dépassé.
pub fn apply(state: &PickBanState, action: Action, rng: impl FnOnce() -> f64) -> Result<PickBanState, PickBanError> {
    let config = &state.config;
    if let Action::Result { winner } = action {
        let Phase::AwaitingResult { game, stage } = &state.phase else { return Err(PickBanError::WrongPhase) };
        let mode = if *game == 0 { config.game0_mode } else { config.modes[(*game - 1) as usize] };
        let mut next = state.clone();
        next.games.push(Game { number: *game, mode, stage: stage.clone(), winner });
        next.bans.clear();
        let wins = next.games.iter().filter(|g| g.number >= 1 && g.winner == winner).count() as i32;
        if wins >= WINS_NEEDED {
            next.phase = Phase::Done { winner };
            return Ok(next);
        }
        let game = game + 1;
        if config.bans_per_turn == 0 {
            next.phase = Phase::Pick { game, by: winner.other() };
            return Ok(next);
        }
        next.phase = Phase::Ban { game, by: winner, remaining: config.bans_per_turn };
        return Ok(skip_bans_if_dead_end(next));
    }

    let (game, by, remaining) = match state.phase {
        Phase::Ban { game, by, remaining } => (game, by, Some(remaining)),
        Phase::Pick { game, by } => (game, by, None),
        _ => return Err(PickBanError::WrongPhase),
    };
    let after_pick = |stage: StageId| PickBanState { phase: Phase::AwaitingResult { game, stage }, ..state.clone() };

    let (is_ban, action_by, stage) = match action {
        Action::Timeout => {
            if remaining.is_some() {
                return Ok(to_pick(state.clone()));
            }
            let avail = available_stages(state);
            let i = ((rng() * avail.len() as f64) as usize).min(avail.len() - 1);
            return Ok(after_pick(avail[i].clone()));
        }
        Action::Ban { by, stage } => (true, by, stage),
        Action::Pick { by, stage } => (false, by, stage),
        Action::Result { .. } => unreachable!(),
    };
    if is_ban != remaining.is_some() {
        return Err(PickBanError::WrongPhase);
    }
    if action_by != by {
        return Err(PickBanError::WrongSide);
    }
    let avail = available_stages(state);
    if !avail.contains(&stage) {
        return Err(PickBanError::StageUnavailable);
    }
    let Some(remaining) = remaining else { return Ok(after_pick(stage)) };
    if avail.len() == 1 {
        return Err(PickBanError::BanWouldEmptyPool);
    }
    let mut next = state.clone();
    next.bans.push(stage);
    if remaining > 1 {
        next.phase = Phase::Ban { game, by, remaining: remaining - 1 };
        Ok(skip_bans_if_dead_end(next))
    } else {
        Ok(to_pick(next))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Side::*;

    fn pools(entries: &[(Mode, &[&str])]) -> BTreeMap<Mode, Vec<StageId>> {
        entries.iter().map(|(m, s)| (*m, s.iter().map(|x| x.to_string()).collect())).collect()
    }
    fn cfg() -> PickBanConfig {
        PickBanConfig {
            game0_stage: "t1".into(),
            game0_mode: Mode::TW,
            modes: vec![Mode::SZ; 7],
            pools: pools(&[(Mode::TW, &["t1", "t2"]), (Mode::SZ, &["s1", "s2", "s3", "s4"])]),
            bans_per_turn: 1,
        }
    }
    fn no_rng() -> f64 {
        0.0
    }
    fn result(w: Side) -> Action {
        Action::Result { winner: w }
    }
    fn ban(by: Side, s: &str) -> Action {
        Action::Ban { by, stage: s.into() }
    }
    fn pick(by: Side, s: &str) -> Action {
        Action::Pick { by, stage: s.into() }
    }
    fn run(s: PickBanState, actions: impl IntoIterator<Item = Action>) -> PickBanState {
        actions.into_iter().fold(s, |st, a| apply(&st, a, no_rng).unwrap())
    }
    fn strs(v: &[&str]) -> Vec<StageId> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn manche_zero_ne_compte_pas() {
        let mut s = start(PickBanConfig { bans_per_turn: 0, ..cfg() }).unwrap();
        s = run(s, [result(B)]);
        for g in 1..=4 {
            let by = if g == 1 { A } else { B };
            assert_eq!(s.phase, Phase::Pick { game: g, by });
            s = run(s, [pick(by, &format!("s{g}")), result(A)]);
        }
        assert_eq!(s.phase, Phase::Done { winner: A });
    }

    #[test]
    fn ban_puis_pick() {
        let mut s = run(start(cfg()).unwrap(), [result(A)]);
        assert_eq!(s.phase, Phase::Ban { game: 1, by: A, remaining: 1 });
        s = run(s, [ban(A, "s1")]);
        assert_eq!(s.phase, Phase::Pick { game: 1, by: B });
        s = run(s, [pick(B, "s2")]);
        assert_eq!(s.phase, Phase::AwaitingResult { game: 1, stage: "s2".into() });
    }

    #[test]
    fn mauvais_camp_et_mauvaise_phase() {
        let s = run(start(cfg()).unwrap(), [result(A)]);
        assert_eq!(apply(&s, ban(B, "s1"), no_rng), Err(PickBanError::WrongSide));
        let p = run(s, [ban(A, "s1")]);
        assert_eq!(apply(&p, pick(A, "s2"), no_rng), Err(PickBanError::WrongSide));
        let s0 = start(cfg()).unwrap();
        assert_eq!(apply(&s0, ban(A, "s1"), no_rng), Err(PickBanError::WrongPhase));
        assert_eq!(apply(&s0, Action::Timeout, no_rng), Err(PickBanError::WrongPhase));
    }

    #[test]
    fn carte_indisponible() {
        let mut s = run(start(cfg()).unwrap(), [result(A), ban(A, "s1")]);
        assert_eq!(apply(&s, pick(B, "s1"), no_rng), Err(PickBanError::StageUnavailable));
        assert_eq!(apply(&s, pick(B, "zzz"), no_rng), Err(PickBanError::StageUnavailable));
        s = run(s, [pick(B, "s2"), result(B)]);
        assert_eq!(apply(&s, ban(B, "s2"), no_rng), Err(PickBanError::StageUnavailable));
    }

    #[test]
    fn une_seule_carte_pas_de_ban() {
        let c = PickBanConfig { pools: pools(&[(Mode::TW, &["t1"]), (Mode::SZ, &["s1", "s2"])]), ..cfg() };
        let s = run(start(c).unwrap(), [result(A), ban(A, "s1"), pick(B, "s2"), result(A)]);
        assert_eq!(available_stages(&s), strs(&["s1"]));
        assert_eq!(s.phase, Phase::Pick { game: 2, by: B });
    }

    #[test]
    fn deux_bans_mais_une_carte_restante() {
        let c = PickBanConfig { bans_per_turn: 2, pools: pools(&[(Mode::TW, &["t1"]), (Mode::SZ, &["s1", "s2"])]), ..cfg() };
        let s = run(start(c).unwrap(), [result(A), ban(A, "s1")]);
        assert_eq!(s.phase, Phase::Pick { game: 1, by: B });
        assert_eq!(available_stages(&s), strs(&["s2"]));
    }

    #[test]
    fn config_invalide() {
        assert_eq!(start(PickBanConfig { modes: vec![Mode::SZ; 6], ..cfg() }), Err(ConfigError::ModesLength(6)));
        assert_eq!(start(PickBanConfig { modes: vec![Mode::SZ; 8], ..cfg() }), Err(ConfigError::ModesLength(8)));
        let mut modes = vec![Mode::SZ; 7];
        modes[3] = Mode::TC;
        assert_eq!(start(PickBanConfig { modes, ..cfg() }), Err(ConfigError::EmptyPool(Mode::TC)));
    }

    #[test]
    fn modes_multiples() {
        use Mode::*;
        let c = PickBanConfig {
            modes: vec![SZ, TC, RM, CB, SZ, TC, RM],
            pools: pools(&[(TW, &["t1"]), (SZ, &["s1", "s2"]), (TC, &["c1", "c2"]), (RM, &["r1", "r2"]), (CB, &["b1", "b2"])]),
            bans_per_turn: 0,
            ..cfg()
        };
        let mut s = run(start(c).unwrap(), [result(A)]);
        let expected: [(Mode, &[&str]); 4] = [(SZ, &["s1", "s2"]), (TC, &["c1", "c2"]), (RM, &["r1", "r2"]), (CB, &["b1", "b2"])];
        for (k, (mode, pool)) in expected.iter().enumerate() {
            let Phase::Pick { by, .. } = s.phase else { panic!("pick attendu") };
            assert_eq!(available_stages(&s), strs(pool));
            s = run(s, [pick(by, pool[0]), result(if k % 2 == 0 { A } else { B })]);
            let last = s.games.last().unwrap();
            assert_eq!((last.number, last.mode, last.stage.as_str()), (k as i32 + 1, *mode, pool[0]));
        }
        assert_eq!(s.games.iter().map(|g| g.mode).collect::<Vec<_>>(), [TW, SZ, TC, RM, CB]);
    }

    #[test]
    fn cartes_jouees_redeviennent_disponibles() {
        let c = PickBanConfig { bans_per_turn: 0, pools: pools(&[(Mode::TW, &["t1"]), (Mode::SZ, &["s1", "s2"])]), ..cfg() };
        let s = run(start(c).unwrap(), [result(A), pick(B, "s1"), result(A), pick(B, "s2"), result(B)]);
        assert_eq!(available_stages(&s), strs(&["s1", "s2"]));
    }

    #[test]
    fn timeouts() {
        let s = run(start(cfg()).unwrap(), [result(A), Action::Timeout]);
        assert_eq!(s.phase, Phase::Pick { game: 1, by: B });
        assert!(s.bans.is_empty());

        let s = run(start(cfg()).unwrap(), [result(A), ban(A, "s1")]);
        let r = apply(&s, Action::Timeout, || 0.0).unwrap();
        assert_eq!(r.phase, Phase::AwaitingResult { game: 1, stage: "s2".into() });
        let r = apply(&s, Action::Timeout, || 0.99).unwrap();
        assert_eq!(r.phase, Phase::AwaitingResult { game: 1, stage: "s4".into() });
    }

    #[test]
    fn deux_bans_successifs() {
        let mut s = run(start(PickBanConfig { bans_per_turn: 2, ..cfg() }).unwrap(), [result(A)]);
        assert_eq!(s.phase, Phase::Ban { game: 1, by: A, remaining: 2 });
        s = run(s, [ban(A, "s1")]);
        assert_eq!(s.phase, Phase::Ban { game: 1, by: A, remaining: 1 });
        s = run(s, [ban(A, "s2")]);
        assert_eq!(s.phase, Phase::Pick { game: 1, by: B });
    }

    #[test]
    fn bans_remis_a_zero() {
        let s0 = run(start(cfg()).unwrap(), [result(A)]);
        let snapshot = s0.clone();
        let s1 = run(s0.clone(), [ban(A, "s1")]);
        assert_eq!(s0, snapshot);
        let s2 = run(s1, [pick(B, "s2"), result(B)]);
        assert!(s2.bans.is_empty());
        assert_eq!(s2.phase, Phase::Ban { game: 2, by: B, remaining: 1 });
    }

    #[test]
    fn action_apres_fin() {
        let mut s = run(start(PickBanConfig { bans_per_turn: 0, ..cfg() }).unwrap(), [result(A)]);
        for g in 1..=4 {
            s = run(s, [pick(B, &format!("s{g}")), result(A)]);
        }
        assert!(matches!(s.phase, Phase::Done { .. }));
        assert_eq!(apply(&s, result(A), no_rng), Err(PickBanError::WrongPhase));
        assert_eq!(apply(&s, Action::Timeout, no_rng), Err(PickBanError::WrongPhase));
    }
}
