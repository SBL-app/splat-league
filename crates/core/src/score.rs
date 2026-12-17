//! Score d'un match en Bo7 (premier à 4 manches).

use serde::{Deserialize, Serialize};

use crate::{Mode, StageId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Side {
    A,
    B,
}

impl Side {
    pub fn other(self) -> Side {
        match self {
            Side::A => Side::B,
            Side::B => Side::A,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Side::A => "A",
            Side::B => "B",
        }
    }

    pub fn parse(s: &str) -> Option<Side> {
        match s {
            "A" => Some(Side::A),
            "B" => Some(Side::B),
            _ => None,
        }
    }
}

/// `number` 0 = manche de pick/ban (non comptée), 1..7 = manches comptées.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Game {
    pub number: i32,
    pub mode: Mode,
    pub stage: StageId,
    pub winner: Side,
}

pub const WINS_NEEDED: i32 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ScoreError {
    #[error("aucune manche comptée")]
    Empty,
    #[error("manches non consécutives")]
    NonConsecutive,
    #[error("manche jouée après la victoire")]
    GameAfterDecided,
    #[error("aucune équipe n'a 4 manches")]
    Undecided,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Score {
    pub a: i32,
    pub b: i32,
    pub winner: Side,
}

pub fn compute_score(games: &[Game]) -> Result<Score, ScoreError> {
    let mut counted: Vec<&Game> = games.iter().filter(|g| g.number >= 1).collect();
    counted.sort_by_key(|g| g.number);
    if counted.is_empty() {
        return Err(ScoreError::Empty);
    }
    if counted.iter().enumerate().any(|(i, g)| g.number != i as i32 + 1) {
        return Err(ScoreError::NonConsecutive);
    }
    let (mut a, mut b) = (0, 0);
    for g in counted {
        if a == WINS_NEEDED || b == WINS_NEEDED {
            return Err(ScoreError::GameAfterDecided);
        }
        match g.winner {
            Side::A => a += 1,
            Side::B => b += 1,
        }
    }
    if a < WINS_NEEDED && b < WINS_NEEDED {
        return Err(ScoreError::Undecided);
    }
    Ok(Score { a, b, winner: if a == WINS_NEEDED { Side::A } else { Side::B } })
}

pub fn forfeit_score(loser: Side) -> Score {
    match loser {
        Side::B => Score { a: WINS_NEEDED, b: 0, winner: Side::A },
        Side::A => Score { a: 0, b: WINS_NEEDED, winner: Side::B },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Side::*;

    fn g(number: i32, winner: Side) -> Game {
        Game { number, mode: Mode::SZ, stage: "s1".into(), winner }
    }
    fn seq(w: &[Side]) -> Vec<Game> {
        w.iter().enumerate().map(|(i, s)| g(i as i32 + 1, *s)).collect()
    }

    #[test]
    fn quatre_deux() {
        assert_eq!(compute_score(&seq(&[A, B, A, B, A, A])), Ok(Score { a: 4, b: 2, winner: A }));
    }
    #[test]
    fn manche_zero_ignoree() {
        let mut games = vec![g(0, B)];
        games.extend(seq(&[A, A, A, A]));
        assert_eq!(compute_score(&games), Ok(Score { a: 4, b: 0, winner: A }));
    }
    #[test]
    fn erreurs() {
        assert_eq!(compute_score(&seq(&[A, A, A, A, B])), Err(ScoreError::GameAfterDecided));
        assert_eq!(compute_score(&[g(1, A), g(2, A), g(4, A)]), Err(ScoreError::NonConsecutive));
        assert_eq!(compute_score(&seq(&[A, B, A, B, A])), Err(ScoreError::Undecided));
        assert_eq!(compute_score(&[]), Err(ScoreError::Empty));
        assert_eq!(compute_score(&[g(0, A)]), Err(ScoreError::Empty));
    }
    #[test]
    fn forfait() {
        assert_eq!(forfeit_score(B), Score { a: 4, b: 0, winner: A });
        assert_eq!(forfeit_score(A), Score { a: 0, b: 4, winner: B });
    }
}
