import type { Result } from "./result";

export const ROSTER_MAX = 8;
export const ADD_QUOTA = 2;
export const TRANSFER_QUOTA = 2;

export type SeasonTeamCtx = {
  seasonTeamId: string;
  divisionRank: number;
  rosterSize: number;
  addsUsed: number;
  transfersInUsed: number;
};

export type PlayerSeasonCtx =
  | { kind: "none" }
  | { kind: "active"; seasonTeamId: string; divisionRank: number }
  | { kind: "left"; lastSeasonTeamId: string; divisionRank: number };

export type MoveKind = "add" | "transfer";
export type MoveError = "ROSTER_FULL" | "ADD_QUOTA" | "TRANSFER_QUOTA" | "DIVISION_RULE" | "SAME_TEAM";

/** Transfert de la division n vers m autorisé ssi m ≤ n + 1 (rang 1 = plus haute). */
export function canTransferDivision(fromRank: number, toRank: number): boolean {
  return toRank <= fromRank + 1;
}

export function classifyJoin(
  player: PlayerSeasonCtx,
  target: SeasonTeamCtx,
  seasonStarted: boolean,
): Result<{ kind: MoveKind; consumesQuota: boolean }, MoveError> {
  if (player.kind === "active" && player.seasonTeamId === target.seasonTeamId) return { ok: false, error: "SAME_TEAM" };
  if (target.rosterSize >= ROSTER_MAX) return { ok: false, error: "ROSTER_FULL" };

  const kind: MoveKind = player.kind === "none" ? "add" : "transfer";
  if (seasonStarted) {
    if (player.kind !== "none" && !canTransferDivision(player.divisionRank, target.divisionRank)) {
      return { ok: false, error: "DIVISION_RULE" };
    }
    if (kind === "transfer" && target.transfersInUsed >= TRANSFER_QUOTA) return { ok: false, error: "TRANSFER_QUOTA" };
    if (kind === "add" && target.addsUsed >= ADD_QUOTA) return { ok: false, error: "ADD_QUOTA" };
  }
  return { ok: true, value: { kind, consumesQuota: seasonStarted } };
}
