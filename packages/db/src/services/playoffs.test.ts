import { and, asc, eq } from "drizzle-orm";
import { describe, expect, test } from "vitest";
import { createTestDb } from "@splat-league/db/test";
import { divisions, games, leagues, matches, organizations, seasonTeams, seasons, teams, weeks } from "../schema";
import { PlayoffsError, advancePlayoffs, setDivisionPlayoffs, startPlayoffs } from "./playoffs";
import { generateDivisionSchedule } from "./season";

/** Division de n équipes T0..Tn-1, calendrier généré, saison passée en cours. */
async function seed(nTeams: number) {
  const db = await createTestDb();
  const [org] = await db.insert(organizations).values({ discordGuildId: "g1", name: "Org" }).returning();
  const organizationId = org!.id;
  const [league] = await db.insert(leagues).values({ organizationId, name: "L" }).returning();
  const [season] = await db
    .insert(seasons)
    .values({ organizationId, leagueId: league!.id, name: "S1", firstMonday: "2027-01-04", status: "registration" })
    .returning();
  const [div] = await db.insert(divisions).values({ organizationId, seasonId: season!.id, rank: 1, name: "D1" }).returning();
  const id: Record<string, string> = {};
  for (let i = 0; i < nTeams; i++) {
    const [t] = await db.insert(teams).values({ organizationId, name: `T${i}` }).returning();
    const [st] = await db
      .insert(seasonTeams)
      .values({ organizationId, seasonId: season!.id, teamId: t!.id, divisionId: div!.id })
      .returning();
    id[`T${i}`] = st!.id;
  }
  await generateDivisionSchedule(db, div!.id);
  await db.update(seasons).set({ status: "running" }).where(eq(seasons.id, season!.id));
  const name = Object.fromEntries(Object.entries(id).map(([k, v]) => [v, k]));
  const divisionId = div!.id;

  /** Le vainqueur de chaque paire l'emporte par forfait de l'autre. */
  const win = async (kind: "regular" | "tiebreak" | "playoff", winner: string, loser: string) => {
    const [m] = await db
      .select()
      .from(matches)
      .where(and(eq(matches.divisionId, divisionId), eq(matches.kind, kind)))
      .then((ms) => ms.filter((x) => [x.teamAId, x.teamBId].sort().join() === [id[winner], id[loser]].sort().join()));
    await db
      .update(matches)
      .set({ status: "forfeit", forfeitLoser: m!.teamAId === id[winner] ? "B" : "A" })
      .where(eq(matches.id, m!.id));
  };
  /** Semaine de départage créée par le staff, après les semaines existantes. */
  const addTiebreak = async (pairs: [string, string][]) => {
    const all = await db.select().from(weeks).where(eq(weeks.divisionId, divisionId)).orderBy(asc(weeks.index));
    const last = all.at(-1)!;
    const day = 7 * 24 * 3600 * 1000;
    const [w] = await db
      .insert(weeks)
      .values({
        organizationId, divisionId, index: last.index + 1, kind: "tiebreak",
        startsAt: new Date(last.startsAt.getTime() + day), endsAt: new Date(last.endsAt.getTime() + day),
      })
      .returning();
    for (const [a, b] of pairs) {
      await db.insert(matches).values({
        organizationId, divisionId, weekId: w!.id, originalWeekId: w!.id, teamAId: id[a]!, teamBId: id[b]!, kind: "tiebreak",
      });
    }
    return w!;
  };
  const playoffMatches = async () =>
    (await db.select().from(matches).where(and(eq(matches.divisionId, divisionId), eq(matches.kind, "playoff"))))
      .sort((x, y) => x.playoffRound! - y.playoffRound! || x.playoffPosition! - y.playoffPosition!)
      .map((m) => ({ round: m.playoffRound, position: m.playoffPosition, pair: `${name[m.teamAId]}-${name[m.teamBId]}`, m }));
  return { db, divisionId, organizationId, win, addTiebreak, playoffMatches };
}

const code = (p: Promise<unknown>) => p.then(() => "OK", (e: unknown) => (e instanceof PlayoffsError ? e.code : e));

/** 4 équipes, classement strict T0 > T1 > T2 > T3. */
async function seedStrict4() {
  const s = await seed(4);
  for (const [w, l] of [["T0", "T1"], ["T0", "T2"], ["T0", "T3"], ["T1", "T2"], ["T1", "T3"], ["T2", "T3"]] as const) {
    await s.win("regular", w, l);
  }
  return s;
}

describe("setDivisionPlayoffs", () => {
  test("top N enregistré, désactivation possible", async () => {
    const { db, divisionId } = await seed(5);
    await setDivisionPlayoffs(db, divisionId, 4);
    expect((await db.select().from(divisions))[0]!.playoffTeams).toBe(4);
    await setDivisionPlayoffs(db, divisionId, null);
    expect((await db.select().from(divisions))[0]!.playoffTeams).toBeNull();
  });

  test("N hors {2, 4, 8} ou supérieur au nombre d'équipes → refus", async () => {
    const { db, divisionId } = await seed(5);
    expect(await code(setDivisionPlayoffs(db, divisionId, 3))).toBe("INVALID_SIZE");
    expect(await code(setDivisionPlayoffs(db, divisionId, 8))).toBe("NOT_ENOUGH_TEAMS");
    expect((await db.select().from(divisions))[0]!.playoffTeams).toBeNull();
  });

  test("playoffs démarrés → configuration figée", async () => {
    const { db, divisionId } = await seedStrict4();
    await setDivisionPlayoffs(db, divisionId, 2);
    await startPlayoffs(db, divisionId);
    expect(await code(setDivisionPlayoffs(db, divisionId, 4))).toBe("ALREADY_STARTED");
  });
});

describe("startPlayoffs", () => {
  test("semaines de playoffs après rattrapage et départage, premier tour 1-4 / 2-3 en semaine 1 des playoffs", async () => {
    const { db, divisionId, addTiebreak, playoffMatches } = await seedStrict4();
    await setDivisionPlayoffs(db, divisionId, 4);
    const tiebreak = await addTiebreak([]); // semaines 1-3 régulières, 4 rattrapage, 5 départage

    expect(await startPlayoffs(db, divisionId)).toEqual({ weeks: 2, matches: 2 });

    const ws = await db.select().from(weeks).where(eq(weeks.divisionId, divisionId)).orderBy(asc(weeks.index));
    expect(ws.map((w) => w.kind)).toEqual(["regular", "regular", "regular", "catchup", "tiebreak", "playoff", "playoff"]);
    expect(ws[5]!.startsAt > tiebreak.endsAt).toBe(true);
    expect(ws[6]!.startsAt > ws[5]!.endsAt).toBe(true);
    const ms = await playoffMatches();
    expect(ms.map(({ round, position, pair }) => ({ round, position, pair }))).toEqual([
      { round: 1, position: 0, pair: "T0-T3" },
      { round: 1, position: 1, pair: "T1-T2" },
    ]);
    expect(ms.every(({ m }) => m.weekId === ws[5]!.id && m.status === "unscheduled")).toBe(true);
  });

  test("égalité non tranchée à la limite du top N → refus, rien d'écrit ; tranchée par départage → accepté", async () => {
    const { db, divisionId, win, addTiebreak, playoffMatches } = await seed(3);
    await win("regular", "T0", "T1");
    await win("regular", "T1", "T2");
    await win("regular", "T2", "T0");
    await setDivisionPlayoffs(db, divisionId, 2);

    expect(await code(startPlayoffs(db, divisionId))).toBe("UNRESOLVED_TIE");
    expect(await playoffMatches()).toEqual([]);
    expect((await db.select().from(weeks)).filter((w) => w.kind === "playoff")).toEqual([]);

    await addTiebreak([["T0", "T1"], ["T0", "T2"], ["T1", "T2"]]);
    await win("tiebreak", "T0", "T1");
    await win("tiebreak", "T0", "T2");
    await win("tiebreak", "T1", "T2");
    await startPlayoffs(db, divisionId);
    expect((await playoffMatches()).map((m) => m.pair)).toEqual(["T0-T1"]);
  });

  test("match de saison régulière non terminé → refus", async () => {
    const { db, divisionId, win } = await seed(4);
    await win("regular", "T0", "T1");
    await setDivisionPlayoffs(db, divisionId, 2);
    expect(await code(startPlayoffs(db, divisionId))).toBe("REGULAR_SEASON_NOT_OVER");
  });

  test("playoffs désactivés → refus ; second appel → refus", async () => {
    const { db, divisionId } = await seedStrict4();
    expect(await code(startPlayoffs(db, divisionId))).toBe("DISABLED");
    await setDivisionPlayoffs(db, divisionId, 2);
    await startPlayoffs(db, divisionId);
    expect(await code(startPlayoffs(db, divisionId))).toBe("ALREADY_STARTED");
  });
});

describe("advancePlayoffs", () => {
  test("tour incomplet → rien ; tour complet → finale en semaine suivante ; finale jouée → rien", async () => {
    const { db, divisionId, organizationId, win, playoffMatches } = await seedStrict4();
    await setDivisionPlayoffs(db, divisionId, 4);
    await startPlayoffs(db, divisionId);

    await win("playoff", "T3", "T0");
    expect(await advancePlayoffs(db, divisionId)).toBe(0);

    // T1-T2 joué : T2 gagne 4-1 (manche 0 de pick/ban non comptée)
    const semi = (await playoffMatches())[1]!.m;
    const g = (number: number, winner: "A" | "B") => ({ organizationId, matchId: semi.id, number, mode: "SZ" as const, stage: "urchin-underpass" as const, winner });
    await db.insert(games).values([g(0, "A"), g(1, "B"), g(2, "A"), g(3, "B"), g(4, "B"), g(5, "B")]);
    await db.update(matches).set({ status: "validated" }).where(eq(matches.id, semi.id));

    expect(await advancePlayoffs(db, divisionId)).toBe(1);
    expect(await advancePlayoffs(db, divisionId)).toBe(0);
    const final = (await playoffMatches())[2]!;
    expect({ round: final.round, position: final.position, pair: final.pair }).toEqual({ round: 2, position: 0, pair: "T3-T2" });
    const ws = await db.select().from(weeks).where(eq(weeks.divisionId, divisionId)).orderBy(asc(weeks.index));
    expect(final.m.weekId).toBe(ws.at(-1)!.id);

    await win("playoff", "T2", "T3");
    expect(await advancePlayoffs(db, divisionId)).toBe(0);
  });
});
