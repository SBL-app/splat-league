import { expect, test } from "vitest";
import { generateRoundRobin } from "./round-robin";

const teams = (n: number) => Array.from({ length: n }, (_, i) => `t${i}`);
const key = (a: string, b: string) => [a, b].sort().join("|");

test("4 équipes → 3 rondes, 2 matchs/ronde, chaque paire une fois", () => {
  const rounds = generateRoundRobin(teams(4));
  expect(rounds).toHaveLength(3);
  rounds.forEach((r) => {
    expect(r.pairings).toHaveLength(2);
    expect(r.bye).toBeNull();
  });
  const pairs = rounds.flatMap((r) => r.pairings.map((p) => key(p.home, p.away))).sort();
  expect(pairs).toHaveLength(6);
  expect(new Set(pairs).size).toBe(6);
});

test("5 équipes → 5 rondes, chaque équipe exemptée exactement une fois", () => {
  const rounds = generateRoundRobin(teams(5));
  expect(rounds).toHaveLength(5);
  expect(rounds.map((r) => r.bye).sort()).toEqual(teams(5));
  const pairs = rounds.flatMap((r) => r.pairings.map((p) => key(p.home, p.away)));
  expect(new Set(pairs).size).toBe(10);
});

test("2 équipes → 1 ronde, 1 match", () => {
  const rounds = generateRoundRobin(["a", "b"]);
  expect(rounds).toHaveLength(1);
  expect(rounds[0]!.pairings).toHaveLength(1);
});

test("aucune équipe deux fois dans une même ronde", () => {
  for (let n = 2; n <= 12; n++) {
    for (const r of generateRoundRobin(teams(n))) {
      const seen = r.pairings.flatMap((p) => [p.home, p.away]);
      if (r.bye) seen.push(r.bye);
      expect(new Set(seen).size).toBe(seen.length);
      expect(seen).toHaveLength(n);
    }
  }
});

test("< 2 équipes ou doublons → throw", () => {
  expect(() => generateRoundRobin(["a"])).toThrow();
  expect(() => generateRoundRobin(["a", "a"])).toThrow();
});
