import type { Side } from "./match/score";

export const POSTPONE_QUOTA = 2;
export const POSTPONE_MAX_PENDING = 1;

/** `used` inclut les reports en attente. */
export type TeamPostponeCtx = { used: number; pending: number };

export function canRequestPostpone(team: TeamPostponeCtx): boolean {
  return team.used < POSTPONE_QUOTA && team.pending < POSTPONE_MAX_PENDING;
}

export type DeadlineOutcome =
  | { kind: "auto_postpone" } // compté pour les deux équipes
  | { kind: "forfeit"; loser: Side }
  | {
      kind: "staff_decision";
      reason: "BOTH_OVER_QUOTA" | "SCHEDULED_NOT_PLAYED" | "CATCHUP_NOT_PLAYED";
    };

export function resolveDeadline(input: {
  scheduled: boolean;
  inCatchup: boolean;
  a: TeamPostponeCtx;
  b: TeamPostponeCtx;
}): DeadlineOutcome {
  if (input.inCatchup) return { kind: "staff_decision", reason: "CATCHUP_NOT_PLAYED" };
  if (input.scheduled) return { kind: "staff_decision", reason: "SCHEDULED_NOT_PLAYED" };
  const aOver = !canRequestPostpone(input.a);
  const bOver = !canRequestPostpone(input.b);
  if (aOver && bOver) return { kind: "staff_decision", reason: "BOTH_OVER_QUOTA" };
  if (aOver) return { kind: "forfeit", loser: "A" };
  if (bOver) return { kind: "forfeit", loser: "B" };
  return { kind: "auto_postpone" };
}
