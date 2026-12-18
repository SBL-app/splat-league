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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConcludedStatus {
    Validated,
    Forfeit,
}

/// Match terminé : ce qu'il faut pour en déduire le score.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConcludedMatch {
    pub status: ConcludedStatus,
    pub forfeit_loser: Option<Side>,
    /// Score repris de l'ancienne plateforme, sans manches (#46).
    pub historical_score: Option<(i32, i32)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum MatchScoreError {
    #[error(transparent)]
    Score(#[from] ScoreError),
    #[error("score historique et manches à la fois")]
    HistoricalWithGames,
}

/// Score d'un match terminé : forfait, sinon score historique, sinon manches.
pub fn match_score(m: &ConcludedMatch, games: &[Game]) -> Result<Score, MatchScoreError> {
    match (m.status, m.historical_score) {
        (ConcludedStatus::Forfeit, _) => Ok(forfeit_score(m.forfeit_loser.unwrap_or(Side::B))),
        (ConcludedStatus::Validated, Some((a, b))) => {
            if games.iter().any(|g| g.number >= 1) {
                return Err(MatchScoreError::HistoricalWithGames);
            }
            Ok(Score { a, b, winner: if a > b { Side::A } else { Side::B } })
        }
        (ConcludedStatus::Validated, None) => Ok(compute_score(games)?),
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

    fn cm(status: ConcludedStatus, loser: Option<Side>, hist: Option<(i32, i32)>) -> ConcludedMatch {
        ConcludedMatch { status, forfeit_loser: loser, historical_score: hist }
    }
    fn hist(a: i32, b: i32) -> ConcludedMatch {
        cm(ConcludedStatus::Validated, None, Some((a, b)))
    }
    #[test]
    fn match_score_historique() {
        assert_eq!(match_score(&hist(4, 1), &[]), Ok(Score { a: 4, b: 1, winner: A }));
        assert_eq!(match_score(&hist(2, 4), &[]), Ok(Score { a: 2, b: 4, winner: B }));
        assert_eq!(match_score(&hist(3, 2), &[]), Ok(Score { a: 3, b: 2, winner: A }));
        assert_eq!(match_score(&hist(4, 1), &[g(1, A)]), Err(MatchScoreError::HistoricalWithGames));
        assert_eq!(match_score(&hist(4, 1), &[g(0, B)]), Ok(Score { a: 4, b: 1, winner: A }));
    }
    #[test]
    fn match_score_forfait_et_manches() {
        let f = cm(ConcludedStatus::Forfeit, Some(B), None);
        assert_eq!(match_score(&f, &[]), Ok(forfeit_score(B)));
        let v = cm(ConcludedStatus::Validated, None, None);
        assert_eq!(match_score(&v, &[]), Err(MatchScoreError::Score(ScoreError::Empty)));
        assert_eq!(match_score(&v, &seq(&[A, A, A, A])), Ok(Score { a: 4, b: 0, winner: A }));
    }
}
