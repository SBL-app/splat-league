import { describe, expect, test } from "vitest";
import { computeScore, forfeitScore, type Game, type Side } from "./score";

const g = (number: number, winner: Side): Game => ({
  number,
  mode: "SZ",
  stage: "s1",
  winner,
});
const seq = (...w: Side[]) => w.map((s, i) => g(i + 1, s));

describe("computeScore", () => {
  test("4-2 → winner A", () => {
    expect(computeScore(seq("A", "B", "A", "B", "A", "A"))).toEqual({ ok: true, value: { a: 4, b: 2, winner: "A" } });
  });
  test("manche 0 ignorée", () => {
    const games = [g(0, "B"), ...seq("A", "A", "A", "A")];
    expect(computeScore(games)).toEqual({ ok: true, value: { a: 4, b: 0, winner: "A" } });
  });
  test("manche après 4 victoires → GAME_AFTER_DECIDED", () => {
    expect(computeScore(seq("A", "A", "A", "A", "B"))).toEqual({ ok: false, error: "GAME_AFTER_DECIDED" });
  });
  test("numéros 1,2,4 → NON_CONSECUTIVE", () => {
    expect(computeScore([g(1, "A"), g(2, "A"), g(4, "A")])).toEqual({ ok: false, error: "NON_CONSECUTIVE" });
  });
  test("3-2 → UNDECIDED", () => {
    expect(computeScore(seq("A", "B", "A", "B", "A"))).toEqual({ ok: false, error: "UNDECIDED" });
  });
  test("[] → EMPTY", () => {
    expect(computeScore([])).toEqual({ ok: false, error: "EMPTY" });
  });
  test("seulement manche 0 → EMPTY", () => {
    expect(computeScore([g(0, "A")])).toEqual({ ok: false, error: "EMPTY" });
  });
});

test("forfeitScore('B') → {a:4,b:0,winner:'A'}", () => {
  expect(forfeitScore("B")).toEqual({ a: 4, b: 0, winner: "A" });
  expect(forfeitScore("A")).toEqual({ a: 0, b: 4, winner: "B" });
});
