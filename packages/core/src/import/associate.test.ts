import { describe, expect, test } from "vitest";
import type { ModeId } from "../splatoon";
import { associateGames, type ExpectedGame, type ImportedBattle } from "./associate";
import type { RosterPlayer } from "./identify";

const start = new Date("2027-01-06T20:00:00Z").getTime();
const since = new Date("2027-01-01T00:00:00Z");
/** Roster : joueurs `<prefix>1..n`, pseudo `<prefix>1#0`, id npln inconnu. */
const roster = (prefix: string, n: number): RosterPlayer[] =>
  Array.from({ length: n }, (_, i) => ({
    userId: `${prefix}${i + 1}`,
    nplnId: null,
    names: [{ name: `${prefix}${i + 1}#0`, validFrom: since }],
  }));
const rosters = { A: roster("a", 5), B: roster("b", 4) };
/** Joueurs vus en partie : pseudo du roster, id npln `n-<pseudo>`. */
const seen = (...ids: string[]) => ids.map((id) => ({ nplnId: `n-${id}`, name: `${id}#0` }));
const A4 = seen("a1", "a2", "a3", "a4");
const B4 = seen("b1", "b2", "b3", "b4");
let minute = 0;
const battle = (
  mode: ModeId, stage: string, teams: [ReturnType<typeof seen>, ReturnType<typeof seen>], winner: 0 | 1,
): ImportedBattle => ({ id: `bt${minute}`, playedAt: new Date(start + (minute += 8) * 60_000), mode, stage, teams, winner });

/** Manches 1..7 imposées, toutes en zones sur une carte différente. */
const STAGES = ["s1", "s2", "s3", "s4", "s5", "s6", "s7"];
const imposed: ExpectedGame[] = STAGES.map((stage, i) => ({ number: i + 1, mode: "SZ", stage }));

describe("associateGames", () => {
  test("match complet 4-2 : manches, vainqueurs, compositions, ids npln à rattacher", () => {
    minute = 0;
    const winners: (0 | 1)[] = [0, 1, 0, 1, 0, 0];
    const battles = winners.map((w, i) => battle("SZ", STAGES[i]!, [B4, A4], w));
    const r = associateGames({ expected: imposed, rosters, battles });

    expect(r.complete).toBe(true);
    expect(r.games.map((g) => [g.number, g.battleId, g.winner])).toEqual([
      [1, "bt0", "B"], [2, "bt8", "A"], [3, "bt16", "B"], [4, "bt24", "A"], [5, "bt32", "B"], [6, "bt40", "B"],
    ]);
    expect(r.games[0]!.composition).toEqual({ A: ["a1", "a2", "a3", "a4"], B: ["b1", "b2", "b3", "b4"] });
    expect(r.unregistered).toEqual([]);
    expect(r.nplnBindings).toHaveLength(8);
    expect(r.nplnBindings).toContainEqual({ userId: "a1", nplnId: "n-a1" });
  });

  test("partie d'entraînement intercalée (mauvaise carte, ou adversaire inconnu) ignorée", () => {
    minute = 0;
    const strangers = seen("x1", "x2", "x3", "x4");
    const battles = [
      battle("SZ", "s1", [A4, B4], 0),
      battle("SZ", "s9", [A4, B4], 1), // carte non prévue
      battle("SZ", "s2", [A4, strangers], 1), // adversaire non reconnu
      battle("SZ", "s2", [A4, B4], 0),
      battle("SZ", "s3", [A4, B4], 0),
      battle("SZ", "s4", [A4, B4], 0),
    ];
    const r = associateGames({ expected: imposed, rosters, battles });
    expect(r.games.map((g) => g.battleId)).toEqual(["bt0", "bt24", "bt32", "bt40"]);
    expect(r.complete).toBe(true);
    expect(r.unregistered).toEqual([]);
  });

  test("changement de joueur entre deux manches", () => {
    minute = 0;
    const withA5 = seen("a1", "a2", "a3", "a5");
    const battles = [battle("SZ", "s1", [A4, B4], 0), battle("SZ", "s2", [withA5, B4], 0)];
    const r = associateGames({ expected: imposed, rosters, battles });
    expect(r.games.map((g) => g.composition.A)).toEqual([["a1", "a2", "a3", "a4"], ["a1", "a2", "a3", "a5"]]);
    expect(r.complete).toBe(false);
  });

  test("joueur non inscrit : signalé avec sa manche et son côté, absent de la composition", () => {
    minute = 0;
    const intrus = { nplnId: "n-zz", name: "Intrus#9" };
    const battles = [battle("SZ", "s1", [B4, [...seen("a1", "a2", "a3"), intrus]], 1)];
    const r = associateGames({ expected: imposed, rosters, battles });
    expect(r.games[0]!.composition.A).toEqual(["a1", "a2", "a3"]);
    expect(r.unregistered).toEqual([{ gameNumber: 1, side: "A", player: intrus }]);
  });

  test("joueur du roster adverse dans l'équipe A → non inscrit côté A", () => {
    minute = 0;
    const battles = [battle("SZ", "s1", [seen("a1", "a2", "a3", "b4"), seen("b1", "b2", "b3", "a4")], 0)];
    const r = associateGames({ expected: imposed, rosters, battles });
    expect(r.unregistered.map((u) => [u.side, u.player.name])).toEqual([["A", "b4#0"], ["B", "a4#0"]]);
  });

  test("manche 0 associée, hors score ; carte de pick/ban inconnue acceptée pour le mode prévu", () => {
    minute = 0;
    const expected: ExpectedGame[] = [
      { number: 0, mode: "TW", stage: "s0" },
      ...(["SZ", "RM", "SZ", "TC"] as const).map((mode, i) => ({ number: i + 1, mode, stage: null })),
    ];
    const battles = [
      battle("TW", "s0", [A4, B4], 1),
      battle("SZ", "s1", [A4, B4], 0),
      battle("RM", "s2", [A4, B4], 0),
      battle("SZ", "s3", [A4, B4], 0),
      battle("TC", "s4", [A4, B4], 0),
    ];
    const r = associateGames({ expected, rosters, battles });
    expect(r.games.map((g) => [g.number, g.winner])).toEqual([[0, "B"], [1, "A"], [2, "A"], [3, "A"], [4, "A"]]);
    expect(r.complete).toBe(true);
  });

  test("arrêt à 4 manches gagnées : parties suivantes ignorées", () => {
    minute = 0;
    const battles = STAGES.slice(0, 5).map((s) => battle("SZ", s, [A4, B4], 0));
    const r = associateGames({ expected: imposed, rosters, battles });
    expect(r.games).toHaveLength(4);
  });

  test("ordre chronologique, quel que soit l'ordre reçu", () => {
    minute = 0;
    const battles = [battle("SZ", "s1", [A4, B4], 0), battle("SZ", "s2", [A4, B4], 1)].reverse();
    expect(associateGames({ expected: imposed, rosters, battles }).games.map((g) => g.number)).toEqual([1, 2]);
  });

  test("forced (sélection staff) : parties prises dans l'ordre, sans contrôle de mode ni de carte", () => {
    minute = 0;
    const battles = [battle("RM", "s9", [A4, B4], 0)];
    const r = associateGames({ expected: imposed, rosters, battles, forced: true });
    expect(r.games.map((g) => [g.number, g.battleId, g.mode, g.stage])).toEqual([[1, "bt0", "RM", "s9"]]);
  });

  test("manche 0 sans partie correspondante : ne bloque pas les manches comptées", () => {
    minute = 0;
    const expected: ExpectedGame[] = [{ number: 0, mode: "TW", stage: "s0" }, ...imposed];
    const battles = [battle("SZ", "s1", [A4, B4], 0), battle("SZ", "s2", [A4, B4], 0)];
    expect(associateGames({ expected, rosters, battles }).games.map((g) => g.number)).toEqual([1, 2]);
  });

  test("pseudo porté aussi par un joueur adverse → ambigu, non inscrit", () => {
    minute = 0;
    const clash = { A: rosters.A, B: [{ userId: "bx", nplnId: null, names: [{ name: "a4#0", validFrom: since }] }, ...rosters.B] };
    const r = associateGames({ expected: imposed, rosters: clash, battles: [battle("SZ", "s1", [A4, B4], 0)] });
    expect(r.unregistered.map((u) => u.player.name)).toEqual(["a4#0"]);
    expect(r.nplnBindings.map((b) => b.userId)).not.toContain("a4");
  });

  test("forced : la manche 0 n'est retenue que si le mode correspond", () => {
    minute = 0;
    const expected: ExpectedGame[] = [{ number: 0, mode: "TW", stage: "s0" }, ...imposed];
    const r = associateGames({ expected, rosters, battles: [battle("SZ", "s9", [A4, B4], 0)], forced: true });
    expect(r.games.map((g) => g.number)).toEqual([1]);
  });
});
