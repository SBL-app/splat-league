import { describe, expect, test } from "vitest";
import { computeStandings, type PlayedMatch } from "./standings";

const reg = (teamA: string, teamB: string, scoreA: number, scoreB: number): PlayedMatch => ({ kind: "regular", teamA, teamB, scoreA, scoreB });
const tb = (teamA: string, teamB: string): PlayedMatch => ({ kind: "tiebreak", teamA, teamB, scoreA: 4, scoreB: 0 });
const ids = (rows: { teamId: string }[]) => rows.map((r) => r.teamId);
const circle = [reg("A", "B", 4, 2), reg("B", "C", 4, 2), reg("C", "A", 4, 2)];

describe("computeStandings", () => {
  test("3 points victoire, 0 défaite, équipe sans match présente avec 0", () => {
    const rows = computeStandings(["A", "B", "C"], [reg("A", "B", 4, 1)]);
    expect(rows[0]).toMatchObject({ teamId: "A", played: 1, wins: 1, losses: 0, points: 3, gamesWon: 4, gamesLost: 1, gameDiff: 3, rank: 1, tiedNeedsStaff: false });
    expect(rows[1]).toMatchObject({ teamId: "C", played: 0, wins: 0, losses: 0, points: 0, gameDiff: 0, rank: 2 });
    expect(rows[2]).toMatchObject({ teamId: "B", played: 1, wins: 0, losses: 1, points: 0, gamesWon: 1, gamesLost: 4, gameDiff: -3, rank: 3 });
  });

  test("égalité points → différence de manches", () => {
    const rows = computeStandings(["B", "A", "C", "D"], [reg("A", "C", 4, 0), reg("B", "D", 4, 3)]);
    expect(ids(rows)).toEqual(["A", "B", "D", "C"]);
    expect(rows.map((r) => r.rank)).toEqual([1, 2, 3, 4]);
  });

  test("égalité points + diff → confrontation directe (2 équipes)", () => {
    const rows = computeStandings(["B", "A", "C", "D"], [
      reg("A", "B", 4, 3), reg("A", "C", 4, 0), reg("D", "A", 4, 0),
      reg("B", "C", 4, 3), reg("B", "D", 4, 3),
    ]);
    expect(rows[0]).toMatchObject({ teamId: "A", points: 6, gameDiff: 1 });
    expect(rows[1]).toMatchObject({ teamId: "B", points: 6, gameDiff: 1 });
    expect(ids(rows)).toEqual(["A", "B", "D", "C"]);
    expect(rows.map((r) => r.rank)).toEqual([1, 2, 3, 4]);
    expect(rows.every((r) => !r.tiedNeedsStaff)).toBe(true);
  });

  test("3 équipes à égalité en cercle (A>B, B>C, C>A, mêmes diffs) → même rank, tiedNeedsStaff", () => {
    const rows = computeStandings(["C", "B", "A", "D"], circle);
    expect(ids(rows)).toEqual(["A", "B", "C", "D"]);
    expect(rows.map((r) => r.rank)).toEqual([1, 1, 1, 4]);
    expect(rows.map((r) => r.tiedNeedsStaff)).toEqual([true, true, true, false]);
  });

  test("forfait 4-0 compté comme 4 manches gagnées", () => {
    const rows = computeStandings(["A", "B"], [reg("A", "B", 4, 0)]);
    expect(rows[0]).toMatchObject({ teamId: "A", gamesWon: 4, gamesLost: 0 });
    expect(rows[1]).toMatchObject({ teamId: "B", gamesWon: 0, gamesLost: 4 });
  });

  test("égalité circulaire à 3 + matchs tiebreak A>B, A>C, B>C → ordre A, B, C, tiedNeedsStaff=false", () => {
    const rows = computeStandings(["C", "B", "A"], [...circle, tb("A", "B"), tb("A", "C"), tb("B", "C")]);
    expect(ids(rows)).toEqual(["A", "B", "C"]);
    expect(rows.map((r) => r.rank)).toEqual([1, 2, 3]);
    expect(rows.every((r) => !r.tiedNeedsStaff)).toBe(true);
  });

  test("match tiebreak n'ajoute ni points ni manches", () => {
    const rows = computeStandings(["A", "B"], [tb("A", "B")]);
    for (const r of rows) expect(r).toMatchObject({ played: 0, wins: 0, losses: 0, points: 0, gamesWon: 0, gamesLost: 0, gameDiff: 0 });
  });

  test("h2h réappliqué après scission partielle : 4 équipes à égalité → A,B,C,D rangs 1..4", () => {
    // h2h interne A=6,B=6,C=3,D=3 (A>B, C>D) ; points et diff globaux égaux
    const rows = computeStandings(["A", "B", "C", "D", "E", "F"], [
      reg("A", "B", 4, 2), reg("A", "C", 4, 2), reg("D", "A", 4, 2), reg("B", "C", 4, 2), reg("B", "D", 4, 2),
      reg("C", "D", 4, 2), reg("C", "E", 4, 2), reg("D", "F", 4, 2), reg("E", "A", 4, 2), reg("F", "B", 4, 2),
    ]);
    const top = rows.filter((r) => ["A", "B", "C", "D"].includes(r.teamId));
    expect(new Set(top.map((r) => r.points)).size).toBe(1);
    expect(new Set(top.map((r) => r.gameDiff)).size).toBe(1);
    expect(ids(top)).toEqual(["A", "B", "C", "D"]);
    expect(top.map((r) => r.rank)).toEqual([rows[0]!.rank, rows[0]!.rank + 1, rows[0]!.rank + 2, rows[0]!.rank + 3]);
    expect(top.every((r) => !r.tiedNeedsStaff)).toBe(true);
  });

  test("égalité partielle : h2h sépare C de A/B → rangs 2,2,4, tiedNeedsStaff seulement sur A et B", () => {
    const rows = computeStandings(["A", "B", "C", "E", "F"], [
      reg("A", "C", 4, 2), reg("B", "C", 4, 2), reg("C", "E", 4, 0), reg("E", "A", 4, 2), reg("F", "B", 4, 2),
    ]);
    expect(ids(rows)).toEqual(["F", "A", "B", "C", "E"]);
    expect(rows.map((r) => r.rank)).toEqual([1, 2, 2, 4, 5]);
    expect(rows.map((r) => r.tiedNeedsStaff)).toEqual([false, true, true, false, false]);
  });

  test("match de playoffs n'affecte pas le classement de la saison régulière", () => {
    const rows = computeStandings(["A", "B"], [reg("A", "B", 4, 3), { kind: "playoff", teamA: "B", teamB: "A", scoreA: 4, scoreB: 0 }]);
    expect(rows[0]).toMatchObject({ teamId: "A", played: 1, wins: 1, points: 3, gamesWon: 4, gamesLost: 3, rank: 1 });
    expect(rows[1]).toMatchObject({ teamId: "B", played: 1, wins: 0, points: 0, gamesWon: 3, gamesLost: 4, rank: 2 });
  });

  test("équipe inconnue → erreur", () => {
    expect(() => computeStandings(["A"], [reg("A", "X", 4, 0)])).toThrow();
  });
});
