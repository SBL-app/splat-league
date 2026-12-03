import { describe, expect, test } from "vitest";
import { forfeitScore } from "./match/score";
import { firstPlayoffRound, nextPlayoffRound } from "./playoffs";

/** Classement sans égalité : T1 rang 1, T2 rang 2… */
const ranked = (n: number) => Array.from({ length: n }, (_, i) => ({ teamId: `T${i + 1}`, rank: i + 1 }));
const pairs = (r: { home: string; away: string }[]) => r.map((p) => `${p.home}-${p.away}`);

describe("firstPlayoffRound", () => {
  test("top 2 → finale directe 1 contre 2", () => {
    expect(firstPlayoffRound(ranked(5), 2)).toEqual({ ok: true, value: [{ home: "T1", away: "T2" }] });
  });

  test("top 4 → 1-4, 2-3", () => {
    const r = firstPlayoffRound(ranked(6), 4);
    expect(r.ok && pairs(r.value)).toEqual(["T1-T4", "T2-T3"]);
  });

  test("top 8 → 1-8, 4-5 | 2-7, 3-6 : 1 et 2 dans des moitiés opposées", () => {
    const r = firstPlayoffRound(ranked(8), 8);
    expect(r.ok && pairs(r.value)).toEqual(["T1-T8", "T4-T5", "T2-T7", "T3-T6"]);
  });
});

describe("firstPlayoffRound — refus", () => {
  test("N hors {2, 4, 8} → INVALID_SIZE", () => {
    for (const n of [0, 1, 3, 6, 16]) expect(firstPlayoffRound(ranked(16), n)).toEqual({ ok: false, error: "INVALID_SIZE" });
  });

  test("N supérieur au nombre d'équipes classées → NOT_ENOUGH_TEAMS", () => {
    expect(firstPlayoffRound(ranked(3), 4)).toEqual({ ok: false, error: "NOT_ENOUGH_TEAMS" });
  });

  test("égalité non tranchée à la limite du top N → UNRESOLVED_TIE", () => {
    const standings = [{ teamId: "A", rank: 1 }, { teamId: "B", rank: 2 }, { teamId: "C", rank: 2 }];
    expect(firstPlayoffRound(standings, 2)).toEqual({ ok: false, error: "UNRESOLVED_TIE" });
  });

  test("égalité hors de la limite (sous le top N) → accepté", () => {
    const standings = [{ teamId: "A", rank: 1 }, { teamId: "B", rank: 2 }, { teamId: "C", rank: 3 }, { teamId: "D", rank: 3 }];
    expect(firstPlayoffRound(standings, 2)).toEqual({ ok: true, value: [{ home: "A", away: "B" }] });
  });
});

describe("nextPlayoffRound", () => {
  const quarter = [
    { home: "T1", away: "T8", winner: "A" as const },
    { home: "T4", away: "T5", winner: "B" as const },
    { home: "T2", away: "T7", winner: "A" as const },
    { home: "T3", away: "T6", winner: null },
  ];

  test("tour incomplet → null", () => {
    expect(nextPlayoffRound(quarter)).toBeNull();
  });

  test("tour complet → vainqueurs appariés dans l'ordre du tableau, forfait compté comme victoire", () => {
    const done = quarter.map((m, i) => (i === 3 ? { ...m, winner: forfeitScore("A").winner } : m));
    expect(nextPlayoffRound(done)).toEqual([{ home: "T1", away: "T5" }, { home: "T2", away: "T6" }]);
  });

  test("finale jouée → plus de tour", () => {
    expect(nextPlayoffRound([{ home: "T1", away: "T2", winner: "B" }])).toEqual([]);
  });
});
