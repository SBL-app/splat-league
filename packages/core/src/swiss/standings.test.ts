import { describe, expect, test } from "vitest";
import { computeSwissStandings, type SwissResult, type SwissStandingRow } from "./standings";

const played = (teamA: string, teamB: string, scoreA: number, scoreB: number): SwissResult => ({ kind: "played", teamA, teamB, scoreA, scoreB });
const notPlayed = (teamA: string, teamB: string): SwissResult => ({ kind: "not_played", teamA, teamB });
const bye = (teamId: string): SwissResult => ({ kind: "bye", teamId });
const ids = (rows: { teamId: string }[]) => rows.map((r) => r.teamId);
const row = (rows: SwissStandingRow[], teamId: string) => rows.find((r) => r.teamId === teamId)!;

describe("computeSwissStandings", () => {
  test("match 4-2 : vainqueur wins 1 / played 1 / gameDiff +2, perdant losses 1 / gameDiff -2", () => {
    const rows = computeSwissStandings(["A", "B"], [played("A", "B", 4, 2)]);
    expect(rows[0]).toMatchObject({ teamId: "A", played: 1, byes: 0, wins: 1, losses: 0, gamesWon: 4, gamesLost: 2, gameDiff: 2, rank: 1 });
    expect(rows[1]).toMatchObject({ teamId: "B", played: 1, byes: 0, wins: 0, losses: 1, gamesWon: 2, gamesLost: 4, gameDiff: -2, rank: 2 });
  });

  test("égalité de victoires → Buchholz : adversaires plus titrés devant", () => {
    // A bat C (1 victoire) ; B bat D (0 victoire). Mêmes victoires et même différence de manches.
    const rows = computeSwissStandings(["A", "B", "C", "D", "E", "F"], [
      played("A", "C", 4, 2), played("B", "D", 4, 2), played("C", "E", 4, 2), played("F", "D", 4, 2),
    ]);
    expect(row(rows, "A")).toMatchObject({ wins: 1, gameDiff: 2, buchholz: 1 });
    expect(row(rows, "B")).toMatchObject({ wins: 1, gameDiff: 2, buchholz: 0 });
    expect(row(rows, "A").rank).toBeLessThan(row(rows, "B").rank);
  });

  test("match non joué : neutre au classement, mais l'adversaire compte dans le Buchholz", () => {
    const rows = computeSwissStandings(["A", "B", "C"], [notPlayed("A", "B"), played("B", "C", 4, 0)]);
    expect(row(rows, "A")).toMatchObject({ played: 0, wins: 0, losses: 0, gamesWon: 0, gamesLost: 0, gameDiff: 0, buchholz: 1 });
    expect(row(rows, "B")).toMatchObject({ played: 1, wins: 1, losses: 0, gameDiff: 4, buchholz: 0 });
    expect(row(rows, "C")).toMatchObject({ played: 1, wins: 0, losses: 1, buchholz: 1 });
  });

  test("bye : victoire 4-0 sans match joué", () => {
    const rows = computeSwissStandings(["A", "B"], [bye("A")]);
    expect(row(rows, "A")).toMatchObject({ wins: 1, losses: 0, gamesWon: 4, gamesLost: 0, gameDiff: 4, byes: 1, played: 0, buchholz: 0, rank: 1 });
    expect(row(rows, "B")).toMatchObject({ wins: 0, byes: 0, played: 0, buchholz: 0, rank: 2 });
  });

  test("victoires, Buchholz et différence de manches égaux → confrontation directe", () => {
    const rows = computeSwissStandings(["B", "A", "C", "D", "E"], [
      played("A", "B", 4, 2), played("C", "A", 4, 2), played("B", "D", 4, 2), played("D", "E", 4, 2),
    ]);
    expect(row(rows, "A")).toMatchObject({ wins: 1, buchholz: 2, gameDiff: 0 });
    expect(row(rows, "B")).toMatchObject({ wins: 1, buchholz: 2, gameDiff: 0 });
    expect(ids(rows)).toEqual(["A", "B", "C", "D", "E"]);
    expect(rows.map((r) => r.rank)).toEqual([1, 2, 3, 4, 5]);
  });

  test("égalité totale → rang partagé et rang suivant sauté (1, 1, 3)", () => {
    const rows = computeSwissStandings(["B", "A", "C"], [bye("A"), bye("B")]);
    expect(ids(rows)).toEqual(["A", "B", "C"]);
    expect(rows.map((r) => r.rank)).toEqual([1, 1, 3]);
  });

  test("équipe sans aucun résultat : tous les compteurs à 0", () => {
    const rows = computeSwissStandings(["A", "B", "Z"], [played("A", "B", 4, 0)]);
    expect(row(rows, "Z")).toMatchObject({ teamId: "Z", played: 0, byes: 0, wins: 0, losses: 0, buchholz: 0, gamesWon: 0, gamesLost: 0, gameDiff: 0 });
  });

  test("équipe inconnue → erreur", () => {
    expect(() => computeSwissStandings(["A"], [played("A", "X", 4, 0)])).toThrow();
    expect(() => computeSwissStandings(["A"], [notPlayed("A", "X")])).toThrow();
    expect(() => computeSwissStandings(["A"], [bye("X")])).toThrow();
  });

  test("teamIds dupliqué → erreur", () => {
    expect(() => computeSwissStandings(["A", "A"], [])).toThrow();
  });

  test("confrontation directe réappliquée après scission partielle : 4 équipes à égalité → rangs 1..4", () => {
    // A, B, C, D : mêmes victoires (2), même Buchholz (7) et même différence de manches (0).
    // Confrontation directe interne A=2, B=2, C=1, D=1 : la scission {A,B}/{C,D} ne suffit
    // qu'au second passage (A bat B, C bat D).
    const rows = computeSwissStandings(["D", "C", "B", "A", "F", "E"], [
      played("A", "B", 4, 2), played("A", "C", 4, 2), played("D", "A", 4, 2), played("B", "C", 4, 2), played("B", "D", 4, 2),
      played("C", "D", 4, 2), played("C", "E", 4, 2), played("D", "F", 4, 2), played("E", "A", 4, 2), played("F", "B", 4, 2),
    ]);
    const top = rows.filter((r) => ["A", "B", "C", "D"].includes(r.teamId));
    expect(new Set(top.map((r) => r.wins)).size).toBe(1);
    expect(new Set(top.map((r) => r.buchholz)).size).toBe(1);
    expect(new Set(top.map((r) => r.gameDiff)).size).toBe(1);
    expect(ids(rows)).toEqual(["A", "B", "C", "D", "E", "F"]);
    expect(rows.map((r) => r.rank)).toEqual([1, 2, 3, 4, 5, 5]);
  });
});
