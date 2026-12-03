import { describe, expect, test } from "vitest";
import {
  applyPickBan,
  availableStages,
  startPickBan,
  type PickBanAction,
  type PickBanConfig,
  type PickBanState,
} from "./pickban";

const cfg = (over: Partial<PickBanConfig> = {}): PickBanConfig => ({
  game0Stage: "t1",
  game0Mode: "TW",
  modes: ["SZ", "SZ", "SZ", "SZ", "SZ", "SZ", "SZ"],
  pools: { TW: ["t1", "t2"], SZ: ["s1", "s2", "s3", "s4"], TC: [], RM: [], CB: [] },
  bansPerTurn: 1,
  ...over,
});

const run = (s: PickBanState, ...actions: PickBanAction[]): PickBanState =>
  actions.reduce((st, a) => {
    const r = applyPickBan(st, a);
    if (!r.ok) throw new Error(r.error);
    return r.value;
  }, s);

describe("pickban", () => {
  test("manche 0 ne compte pas : B gagne manche 0, A gagne 1..4 → done winner A", () => {
    const c = cfg({ bansPerTurn: 0 });
    let s = startPickBan(c);
    s = run(s, { type: "result", winner: "B" });
    for (let g = 1; g <= 4; g++) {
      const by = g === 1 ? "A" : "B"; // perdant de la manche précédente
      expect(s.phase).toEqual({ kind: "pick", game: g, by });
      s = run(s, { type: "pick", by, stage: `s${g}` }, { type: "result", winner: "A" });
    }
    expect(s.phase).toEqual({ kind: "done", winner: "A" });
  });

  test("après manche 0 gagnée par A : phase ban by A, puis pick by B", () => {
    let s = run(startPickBan(cfg()), { type: "result", winner: "A" });
    expect(s.phase).toEqual({ kind: "ban", game: 1, by: "A", remaining: 1 });
    s = run(s, { type: "ban", by: "A", stage: "s1" });
    expect(s.phase).toEqual({ kind: "pick", game: 1, by: "B" });
    s = run(s, { type: "pick", by: "B", stage: "s2" });
    expect(s.phase).toEqual({ kind: "awaiting_result", game: 1, stage: "s2" });
  });

  test("ban/pick par le mauvais camp → WRONG_SIDE", () => {
    const s = run(startPickBan(cfg()), { type: "result", winner: "A" });
    expect(applyPickBan(s, { type: "ban", by: "B", stage: "s1" })).toEqual({ ok: false, error: "WRONG_SIDE" });
    const p = run(s, { type: "ban", by: "A", stage: "s1" });
    expect(applyPickBan(p, { type: "pick", by: "A", stage: "s2" })).toEqual({ ok: false, error: "WRONG_SIDE" });
  });

  test("mauvaise phase → WRONG_PHASE", () => {
    const s = startPickBan(cfg());
    expect(applyPickBan(s, { type: "ban", by: "A", stage: "s1" })).toEqual({ ok: false, error: "WRONG_PHASE" });
    expect(applyPickBan(s, { type: "timeout" })).toEqual({ ok: false, error: "WRONG_PHASE" });
  });

  test("carte déjà jouée ou bannie non disponible → STAGE_UNAVAILABLE", () => {
    let s = run(startPickBan(cfg()), { type: "result", winner: "A" }, { type: "ban", by: "A", stage: "s1" });
    expect(applyPickBan(s, { type: "pick", by: "B", stage: "s1" })).toEqual({ ok: false, error: "STAGE_UNAVAILABLE" });
    expect(applyPickBan(s, { type: "pick", by: "B", stage: "zzz" })).toEqual({ ok: false, error: "STAGE_UNAVAILABLE" });
    s = run(s, { type: "pick", by: "B", stage: "s2" }, { type: "result", winner: "B" });
    // B a gagné : B bannit ; s2 jouée → indisponible
    expect(applyPickBan(s, { type: "ban", by: "B", stage: "s2" })).toEqual({ ok: false, error: "STAGE_UNAVAILABLE" });
  });

  test("ban qui viderait la liste → BAN_WOULD_EMPTY_POOL", () => {
    const c = cfg({ pools: { TW: ["t1"], SZ: ["s1", "s2"], TC: [], RM: [], CB: [] } });
    let s = run(startPickBan(c), { type: "result", winner: "A" }, { type: "ban", by: "A", stage: "s1" });
    s = run(s, { type: "pick", by: "B", stage: "s2" }, { type: "result", winner: "A" });
    // manche 2 : pool de 2, 1 jouée (s2), s1 dispo seul
    expect(availableStages(s)).toEqual(["s1"]);
    expect(applyPickBan(s, { type: "ban", by: "A", stage: "s1" })).toEqual({ ok: false, error: "BAN_WOULD_EMPTY_POOL" });
  });

  test("toutes les cartes du mode jouées → les jouées redeviennent disponibles", () => {
    const c = cfg({ bansPerTurn: 0, pools: { TW: ["t1"], SZ: ["s1", "s2"], TC: [], RM: [], CB: [] } });
    let s = run(startPickBan(c), { type: "result", winner: "A" }, { type: "pick", by: "B", stage: "s1" });
    s = run(s, { type: "result", winner: "A" }, { type: "pick", by: "B", stage: "s2" });
    s = run(s, { type: "result", winner: "B" });
    expect(availableStages(s).sort()).toEqual(["s1", "s2"]);
  });

  test("timeout en ban → phase pick, aucun ban", () => {
    const s = run(startPickBan(cfg()), { type: "result", winner: "A" }, { type: "timeout" });
    expect(s.phase).toEqual({ kind: "pick", game: 1, by: "B" });
    expect(s.bans).toEqual([]);
  });

  test("timeout en pick → carte = availableStages[floor(rng()*n)]", () => {
    const s = run(startPickBan(cfg()), { type: "result", winner: "A" }, { type: "ban", by: "A", stage: "s1" });
    const r = applyPickBan(s, { type: "timeout" }, () => 0);
    expect(r.ok && r.value.phase).toEqual({ kind: "awaiting_result", game: 1, stage: "s2" });
    const r2 = applyPickBan(s, { type: "timeout" }, () => 0.99);
    expect(r2.ok && r2.value.phase).toEqual({ kind: "awaiting_result", game: 1, stage: "s4" });
  });

  test("bansPerTurn = 2 → deux bans successifs du même camp", () => {
    let s = run(startPickBan(cfg({ bansPerTurn: 2 })), { type: "result", winner: "A" });
    expect(s.phase).toEqual({ kind: "ban", game: 1, by: "A", remaining: 2 });
    s = run(s, { type: "ban", by: "A", stage: "s1" });
    expect(s.phase).toEqual({ kind: "ban", game: 1, by: "A", remaining: 1 });
    s = run(s, { type: "ban", by: "A", stage: "s2" });
    expect(s.phase).toEqual({ kind: "pick", game: 1, by: "B" });
  });

  test("bans remis à zéro à chaque manche ; l'état n'est pas muté", () => {
    const s0 = run(startPickBan(cfg()), { type: "result", winner: "A" });
    const snapshot = JSON.stringify(s0);
    const s1 = run(s0, { type: "ban", by: "A", stage: "s1" });
    expect(JSON.stringify(s0)).toBe(snapshot);
    const s2 = run(s1, { type: "pick", by: "B", stage: "s2" }, { type: "result", winner: "B" });
    expect(s2.bans).toEqual([]);
    expect(s2.phase).toEqual({ kind: "ban", game: 2, by: "B", remaining: 1 });
  });

  test("action après done → WRONG_PHASE", () => {
    let s = startPickBan(cfg({ bansPerTurn: 0 }));
    s = run(s, { type: "result", winner: "A" });
    for (let g = 1; g <= 4; g++) s = run(s, { type: "pick", by: "B", stage: `s${g}` }, { type: "result", winner: "A" });
    expect(s.phase.kind).toBe("done");
    for (const a of [{ type: "result", winner: "A" }, { type: "timeout" }] as PickBanAction[])
      expect(applyPickBan(s, a)).toEqual({ ok: false, error: "WRONG_PHASE" });
  });
});
