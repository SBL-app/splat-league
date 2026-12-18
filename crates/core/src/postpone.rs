//! Reports (SPEC §8).

use crate::Side;
use crate::standings::MatchKind;

pub const POSTPONE_QUOTA: i32 = 2;
pub const POSTPONE_MAX_PENDING: i32 = 1;

/// `used` inclut les reports en attente.
#[derive(Debug, Clone, Copy)]
pub struct TeamPostponeCtx {
    pub used: i32,
    pub pending: i32,
}

/// Aucun report possible en playoffs ni en pré-saison.
pub fn can_request_postpone(team: TeamPostponeCtx, kind: MatchKind) -> bool {
    !matches!(kind, MatchKind::Playoff | MatchKind::Preseason)
        && team.used < POSTPONE_QUOTA
        && team.pending < POSTPONE_MAX_PENDING
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StaffReason {
    BothOverQuota,
    ScheduledNotPlayed,
    CatchupNotPlayed,
    /// Le staff prononce le forfait d'une seule équipe (pas de double forfait).
    PlayoffNotPlayed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeadlineOutcome {
    /// Compté pour les deux équipes.
    AutoPostpone,
    Forfeit {
        loser: Side,
    },
    StaffDecision {
        reason: StaffReason,
    },
    /// Match de pré-saison non joué à la deadline : aucun forfait, aucune sanction, aucun report.
    NotPlayed,
}

pub struct DeadlineInput {
    pub kind: MatchKind,
    pub scheduled: bool,
    pub in_catchup: bool,
    pub a: TeamPostponeCtx,
    pub b: TeamPostponeCtx,
}

pub fn resolve_deadline(i: DeadlineInput) -> DeadlineOutcome {
    use DeadlineOutcome::*;
    let staff = |reason| StaffDecision { reason };
    if i.kind == MatchKind::Preseason {
        return NotPlayed;
    }
    if i.kind == MatchKind::Playoff {
        return staff(StaffReason::PlayoffNotPlayed);
    }
    if i.in_catchup {
        return staff(StaffReason::CatchupNotPlayed);
    }
    if i.scheduled {
        return staff(StaffReason::ScheduledNotPlayed);
    }
    match (!can_request_postpone(i.a, i.kind), !can_request_postpone(i.b, i.kind)) {
        (true, true) => staff(StaffReason::BothOverQuota),
        (true, false) => Forfeit { loser: Side::A },
        (false, true) => Forfeit { loser: Side::B },
        (false, false) => AutoPostpone,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const OK: TeamPostponeCtx = TeamPostponeCtx { used: 0, pending: 0 };
    const OVER: TeamPostponeCtx = TeamPostponeCtx { used: 2, pending: 0 };

    #[test]
    fn demande() {
        assert!(!can_request_postpone(TeamPostponeCtx { used: 1, pending: 1 }, MatchKind::Regular));
        assert!(!can_request_postpone(OVER, MatchKind::Regular));
        assert!(can_request_postpone(TeamPostponeCtx { used: 1, pending: 0 }, MatchKind::Regular));
        assert!(!can_request_postpone(OK, MatchKind::Playoff));
        assert!(!can_request_postpone(OK, MatchKind::Preseason));
    }

    #[test]
    fn deadline_preseason() {
        let base = DeadlineInput { kind: MatchKind::Preseason, scheduled: false, in_catchup: false, a: OK, b: OK };
        assert_eq!(resolve_deadline(DeadlineInput { ..base }), DeadlineOutcome::NotPlayed);
        assert_eq!(resolve_deadline(DeadlineInput { scheduled: true, ..base }), DeadlineOutcome::NotPlayed);
        assert_eq!(resolve_deadline(DeadlineInput { in_catchup: true, a: OVER, b: OVER, ..base }), DeadlineOutcome::NotPlayed);
    }

    #[test]
    fn deadline() {
        let base = || DeadlineInput { kind: MatchKind::Regular, scheduled: false, in_catchup: false, a: OK, b: OK };
        let staff = |reason| DeadlineOutcome::StaffDecision { reason };
        assert_eq!(resolve_deadline(DeadlineInput { kind: MatchKind::Playoff, ..base() }), staff(StaffReason::PlayoffNotPlayed));
        assert_eq!(
            resolve_deadline(DeadlineInput { in_catchup: true, scheduled: true, a: OVER, ..base() }),
            staff(StaffReason::CatchupNotPlayed)
        );
        assert_eq!(
            resolve_deadline(DeadlineInput { scheduled: true, a: OVER, ..base() }),
            staff(StaffReason::ScheduledNotPlayed)
        );
        assert_eq!(resolve_deadline(base()), DeadlineOutcome::AutoPostpone);
        assert_eq!(resolve_deadline(DeadlineInput { a: OVER, ..base() }), DeadlineOutcome::Forfeit { loser: Side::A });
        assert_eq!(resolve_deadline(DeadlineInput { b: OVER, ..base() }), DeadlineOutcome::Forfeit { loser: Side::B });
        assert_eq!(resolve_deadline(DeadlineInput { a: OVER, b: OVER, ..base() }), staff(StaffReason::BothOverQuota));
    }
}
