import type { Result } from "./result";

export const ROSTER_MAX = 8;
export const ROSTER_MIN = 4;
export const ADD_QUOTA = 2;
export const TRANSFER_QUOTA = 2;

export type SeasonTeamCtx = {
  seasonTeamId: string;
  divisionRank: number;
  rosterSize: number;
  addsUsed: number;
  transfersInUsed: number;
};

/**
 * building : inscriptions ouvertes, ni minimum ni quotas.
 * locked : inscriptions closes ou pré-saison, minimum appliqué, pas de quotas.
 * in_season : dès la semaine 1 de la saison régulière, minimum et quotas.
 */
export type RosterPhase = "building" | "locked" | "in_season";

export type PlayerSeasonCtx =
  | { kind: "none" }
  | { kind: "active"; seasonTeamId: string; divisionRank: number; rosterSize: number }
  | { kind: "left"; lastSeasonTeamId: string; divisionRank: number };

export type MoveKind = "add" | "transfer";
export type MoveError = "ROSTER_MIN" | "ROSTER_FULL" | "ADD_QUOTA" | "TRANSFER_QUOTA" | "DIVISION_RULE" | "SAME_TEAM";

/** Transfert de la division n vers m autorisé ssi m ≤ n + 1 (rang 1 = plus haute). */
export function canTransferDivision(fromRank: number, toRank: number): boolean {
  return toRank <= fromRank + 1;
}

/** Une équipe est plaçable (division, pré-saison) ssi elle respecte le roster minimum. */
export function meetsRosterMinimum(rosterSize: number): boolean {
  return rosterSize >= ROSTER_MIN;
}

function departureBreaksMinimum(rosterSize: number, phase: RosterPhase): boolean {
  return phase !== "building" && !meetsRosterMinimum(rosterSize - 1);
}

export function classifyJoin(
  player: PlayerSeasonCtx,
  target: SeasonTeamCtx,
  phase: RosterPhase,
  /** offQuota : ajout hors quota accordé par le staff, ignore et ne consomme pas les quotas. */
  opts: { offQuota?: boolean } = {},
): Result<{ kind: MoveKind; consumesQuota: boolean }, MoveError> {
  if (player.kind === "active" && player.seasonTeamId === target.seasonTeamId) return { ok: false, error: "SAME_TEAM" };
  if (player.kind === "active" && departureBreaksMinimum(player.rosterSize, phase)) {
    return { ok: false, error: "ROSTER_MIN" };
  }
  if (target.rosterSize >= ROSTER_MAX) return { ok: false, error: "ROSTER_FULL" };

  const kind: MoveKind = player.kind === "none" ? "add" : "transfer";
  const inSeason = phase === "in_season";
  if (inSeason) {
    if (player.kind !== "none" && !canTransferDivision(player.divisionRank, target.divisionRank)) {
      return { ok: false, error: "DIVISION_RULE" };
    }
    if (opts.offQuota) return { ok: true, value: { kind, consumesQuota: false } };
    if (kind === "transfer" && target.transfersInUsed >= TRANSFER_QUOTA) return { ok: false, error: "TRANSFER_QUOTA" };
    if (kind === "add" && target.addsUsed >= ADD_QUOTA) return { ok: false, error: "ADD_QUOTA" };
  }
  return { ok: true, value: { kind, consumesQuota: inSeason } };
}

/** Départ d'un joueur. Le staff peut forcer un départ sous le minimum ; `belowMinimum` le signale. */
export function classifyLeave(
  rosterSize: number,
  phase: RosterPhase,
  by: "member" | "staff",
): Result<{ belowMinimum: boolean }, "ROSTER_MIN"> {
  const belowMinimum = departureBreaksMinimum(rosterSize, phase);
  if (belowMinimum && by !== "staff") return { ok: false, error: "ROSTER_MIN" };
  return { ok: true, value: { belowMinimum } };
}
