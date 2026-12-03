import { describe, expect, test } from "vitest";
import { canTransferDivision, classifyJoin, type SeasonTeamCtx } from "./roster";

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
    for (const started of [false, true]) {
      expect(classifyJoin({ kind: "none" }, team({ rosterSize: 8 }), started)).toEqual({ ok: false, error: "ROSTER_FULL" });
    }
  });

  test("ajout en saison: 3e ajout → ADD_QUOTA", () => {
    expect(classifyJoin({ kind: "none" }, team({ addsUsed: 1 }), true)).toEqual({ ok: true, value: { kind: "add", consumesQuota: true } });
    expect(classifyJoin({ kind: "none" }, team({ addsUsed: 2 }), true)).toEqual({ ok: false, error: "ADD_QUOTA" });
  });

  test("transfert en saison: 3e transfert entrant → TRANSFER_QUOTA", () => {
    const p = { kind: "active", seasonTeamId: "a", divisionRank: 2 } as const;
    expect(classifyJoin(p, team({ transfersInUsed: 1 }), true).ok).toBe(true);
    expect(classifyJoin(p, team({ transfersInUsed: 2 }), true)).toEqual({ ok: false, error: "TRANSFER_QUOTA" });
  });

  test("joueur 'left' d'une D1 rejoint une D3 → DIVISION_RULE (pas un ajout)", () => {
    const p = { kind: "left", lastSeasonTeamId: "a", divisionRank: 1 } as const;
    expect(classifyJoin(p, team({ divisionRank: 3 }), true)).toEqual({ ok: false, error: "DIVISION_RULE" });
  });

  test("joueur 'left' rejoint une D2 → transfer, consumesQuota", () => {
    const p = { kind: "left", lastSeasonTeamId: "a", divisionRank: 1 } as const;
    expect(classifyJoin(p, team({ divisionRank: 2 }), true)).toEqual({ ok: true, value: { kind: "transfer", consumesQuota: true } });
  });

  test("même équipe → SAME_TEAM", () => {
    const p = { kind: "active", seasonTeamId: "t", divisionRank: 2 } as const;
    expect(classifyJoin(p, team(), true)).toEqual({ ok: false, error: "SAME_TEAM" });
    expect(classifyJoin(p, team(), false)).toEqual({ ok: false, error: "SAME_TEAM" });
  });

  test("avant saison: transfert D1→D5 autorisé, consumesQuota=false", () => {
    const p = { kind: "active", seasonTeamId: "a", divisionRank: 1 } as const;
    expect(classifyJoin(p, team({ divisionRank: 5, transfersInUsed: 9 }), false)).toEqual({ ok: true, value: { kind: "transfer", consumesQuota: false } });
  });
});
