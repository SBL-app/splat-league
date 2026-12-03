import { describe, expect, test } from "vitest";
import { canTransferDivision, classifyJoin, classifyLeave, meetsRosterMinimum, type RosterPhase, type SeasonTeamCtx } from "./roster";

const team = (o: Partial<SeasonTeamCtx> = {}): SeasonTeamCtx => ({
  seasonTeamId: "t",
  divisionRank: 2,
  rosterSize: 5,
  addsUsed: 0,
  transfersInUsed: 0,
  ...o,
});

describe("roster", () => {
  test("canTransferDivision: D1→D2 ok, D1→D3 non, D7→D1 ok, D3→D3 ok", () => {
    expect(canTransferDivision(1, 2)).toBe(true);
    expect(canTransferDivision(1, 3)).toBe(false);
    expect(canTransferDivision(7, 1)).toBe(true);
    expect(canTransferDivision(3, 3)).toBe(true);
  });

  test("roster à 8 → ROSTER_FULL (avant et après début)", () => {
    for (const phase of ["building", "locked", "in_season"] as RosterPhase[]) {
      expect(classifyJoin({ kind: "none" }, team({ rosterSize: 8 }), phase)).toEqual({ ok: false, error: "ROSTER_FULL" });
    }
  });

  test("ajout en saison: 3e ajout → ADD_QUOTA", () => {
    expect(classifyJoin({ kind: "none" }, team({ addsUsed: 1 }), "in_season")).toEqual({ ok: true, value: { kind: "add", consumesQuota: true } });
    expect(classifyJoin({ kind: "none" }, team({ addsUsed: 2 }), "in_season")).toEqual({ ok: false, error: "ADD_QUOTA" });
  });

  test("transfert en saison: 3e transfert entrant → TRANSFER_QUOTA", () => {
    const p = { kind: "active", seasonTeamId: "a", divisionRank: 2, rosterSize: 5 } as const;
    expect(classifyJoin(p, team({ transfersInUsed: 1 }), "in_season").ok).toBe(true);
    expect(classifyJoin(p, team({ transfersInUsed: 2 }), "in_season")).toEqual({ ok: false, error: "TRANSFER_QUOTA" });
  });

  test("joueur 'left' d'une D1 rejoint une D3 → DIVISION_RULE (pas un ajout)", () => {
    const p = { kind: "left", lastSeasonTeamId: "a", divisionRank: 1 } as const;
    expect(classifyJoin(p, team({ divisionRank: 3 }), "in_season")).toEqual({ ok: false, error: "DIVISION_RULE" });
  });

  test("joueur 'left' rejoint une D2 → transfer, consumesQuota", () => {
    const p = { kind: "left", lastSeasonTeamId: "a", divisionRank: 1 } as const;
    expect(classifyJoin(p, team({ divisionRank: 2 }), "in_season")).toEqual({ ok: true, value: { kind: "transfer", consumesQuota: true } });
  });

  test("même équipe → SAME_TEAM", () => {
    const p = { kind: "active", seasonTeamId: "t", divisionRank: 2, rosterSize: 5 } as const;
    expect(classifyJoin(p, team(), "in_season")).toEqual({ ok: false, error: "SAME_TEAM" });
    expect(classifyJoin(p, team(), "building")).toEqual({ ok: false, error: "SAME_TEAM" });
  });

  test("avant saison (constitution ou verrouillé): transfert D1→D5 autorisé, consumesQuota=false", () => {
    const p = { kind: "active", seasonTeamId: "a", divisionRank: 1, rosterSize: 5 } as const;
    for (const phase of ["building", "locked"] as RosterPhase[]) {
      expect(classifyJoin(p, team({ divisionRank: 5, transfersInUsed: 9 }), phase)).toEqual({ ok: true, value: { kind: "transfer", consumesQuota: false } });
    }
  });

  test("transfert sortant d'une équipe à 4 → ROSTER_MIN hors constitution, prioritaire sur quota/division/roster plein", () => {
    const p = { kind: "active", seasonTeamId: "a", divisionRank: 1, rosterSize: 4 } as const;
    const worst = team({ rosterSize: 8, divisionRank: 5, transfersInUsed: 2 });
    for (const phase of ["locked", "in_season"] as RosterPhase[]) {
      expect(classifyJoin(p, team(), phase)).toEqual({ ok: false, error: "ROSTER_MIN" });
      expect(classifyJoin(p, worst, phase)).toEqual({ ok: false, error: "ROSTER_MIN" });
    }
    expect(classifyJoin(p, team(), "building")).toEqual({ ok: true, value: { kind: "transfer", consumesQuota: false } });
  });

  test("transfert sortant d'une équipe à 5 → accepté", () => {
    const p = { kind: "active", seasonTeamId: "a", divisionRank: 2, rosterSize: 5 } as const;
    expect(classifyJoin(p, team(), "in_season")).toEqual({ ok: true, value: { kind: "transfer", consumesQuota: true } });
  });

  test("départ d'une équipe à 4 → ROSTER_MIN en verrouillé/saison, accepté en constitution", () => {
    for (const phase of ["locked", "in_season"] as RosterPhase[]) {
      expect(classifyLeave(4, phase, "member")).toEqual({ ok: false, error: "ROSTER_MIN" });
    }
    expect(classifyLeave(4, "building", "member")).toEqual({ ok: true, value: { belowMinimum: false } });
  });

  test("départ d'une équipe à 5 → accepté", () => {
    expect(classifyLeave(5, "in_season", "member")).toEqual({ ok: true, value: { belowMinimum: false } });
  });

  test("départ forcé par le staff d'une équipe à 4 → accepté, signalé sous le minimum", () => {
    expect(classifyLeave(4, "in_season", "staff")).toEqual({ ok: true, value: { belowMinimum: true } });
  });

  test("ajout hors quota (staff) avec quotas épuisés → accepté, ne consomme pas de quota", () => {
    const exhausted = team({ addsUsed: 2, transfersInUsed: 2 });
    expect(classifyJoin({ kind: "none" }, exhausted, "in_season", { offQuota: true })).toEqual({ ok: true, value: { kind: "add", consumesQuota: false } });
    const p = { kind: "left", lastSeasonTeamId: "a", divisionRank: 2 } as const;
    expect(classifyJoin(p, exhausted, "in_season", { offQuota: true })).toEqual({ ok: true, value: { kind: "transfer", consumesQuota: false } });
  });

  test("ajout hors quota: roster plein, règle de division et même équipe toujours appliqués", () => {
    expect(classifyJoin({ kind: "none" }, team({ rosterSize: 8 }), "in_season", { offQuota: true })).toEqual({ ok: false, error: "ROSTER_FULL" });
    const p = { kind: "active", seasonTeamId: "a", divisionRank: 1, rosterSize: 5 } as const;
    expect(classifyJoin(p, team({ divisionRank: 3 }), "in_season", { offQuota: true })).toEqual({ ok: false, error: "DIVISION_RULE" });
    const self = { kind: "active", seasonTeamId: "t", divisionRank: 2, rosterSize: 5 } as const;
    expect(classifyJoin(self, team(), "in_season", { offQuota: true })).toEqual({ ok: false, error: "SAME_TEAM" });
  });

  test("éligibilité au placement: 3 joueurs non, 4 oui", () => {
    expect(meetsRosterMinimum(3)).toBe(false);
    expect(meetsRosterMinimum(4)).toBe(true);
  });
});
