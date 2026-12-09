import { eq } from "drizzle-orm";
import { describe, expect, test } from "vitest";
import { STAGES } from "@splat-league/core";
import { createTestDb } from "@splat-league/db/test";
import { divisions, leagues, matches, organizations, seasonTeams, seasons, teams, weeks } from "../schema";
import { generateDivisionSchedule } from "./season";
import {
  InvalidBansPerTurnError, InvalidGamesError, InvalidModeError, InvalidStageError, MissingPoolError,
  WeekLockedError, seasonWeeksConfigStatus, setSeasonWeekConfig, setWeekConfig, stagesForMode, weekConfig,
  type WeekConfig,
} from "./week-config";

const S1 = STAGES[0]!.id;
const S2 = STAGES[1]!.id;
const nums = [1, 2, 3, 4, 5, 6, 7] as const;
const imposed = (): Extract<WeekConfig, { mapMode: "imposed" }> => ({
  mapMode: "imposed",
  games: nums.map((n) => ({ number: n, mode: n % 2 ? "SZ" : "TC", stage: S1 })),
});
const pickban = (): Extract<WeekConfig, { mapMode: "pickban" }> => ({
  mapMode: "pickban",
  game0Stage: S1,
  bansPerTurn: 2,
  games: nums.map((n) => ({ number: n, mode: n % 2 ? "SZ" : "TC" })),
  pools: [{ mode: "SZ", allStages: true }, { mode: "TC", allStages: false, stages: [S1, S2] }],
});

async function seed(nDivisions = 3) {
  const db = await createTestDb();
  const [org] = await db.insert(organizations).values({ discordGuildId: "g1", name: "Org" }).returning();
  const [league] = await db.insert(leagues).values({ organizationId: org!.id, name: "L" }).returning();
  const [season] = await db
    .insert(seasons)
    .values({ organizationId: org!.id, leagueId: league!.id, name: "S1", firstMonday: "2027-01-04", status: "registration" })
    .returning();
  const divs = [];
  for (let d = 0; d < nDivisions; d++) {
    const [div] = await db
      .insert(divisions)
      .values({ organizationId: org!.id, seasonId: season!.id, rank: d + 1, name: `D${d}` })
      .returning();
    for (let i = 0; i < 4; i++) {
      const [t] = await db.insert(teams).values({ organizationId: org!.id, name: `T${d}-${i}` }).returning();
      await db.insert(seasonTeams).values({ organizationId: org!.id, seasonId: season!.id, teamId: t!.id, divisionId: div!.id });
    }
    await generateDivisionSchedule(db, div!.id);
    divs.push(div!);
  }
  const ws = await db.select().from(weeks);
  return { db, season: season!, divs, ws };
}

describe("week-config", () => {
  test("null tant que non configuré", async () => {
    const { db, ws } = await seed(1);
    expect(await weekConfig(db, ws[0]!.id)).toBeNull();
  });

  test("imposed puis relecture identique", async () => {
    const { db, ws } = await seed(1);
    await setWeekConfig(db, ws[0]!.id, imposed());
    expect(await weekConfig(db, ws[0]!.id)).toEqual(imposed());
  });

  test("pickban (allStages + liste explicite), puis retour en imposed nettoie", async () => {
    const { db, ws } = await seed(1);
    const id = ws[0]!.id;
    await setWeekConfig(db, id, pickban());
    const cfg = (await weekConfig(db, id))!;
    expect(cfg).toEqual(pickban());
    expect(stagesForMode(cfg, "SZ")).toEqual(STAGES.map((s) => s.id));
    expect(stagesForMode(cfg, "TC")).toEqual([S1, S2]);
    expect(stagesForMode(cfg, "RM")).toEqual([]);
    const [row] = await db.select().from(weeks).where(eq(weeks.id, id));
    expect(row!.game0Mode).toBe("TW");
    await setWeekConfig(db, id, imposed());
    expect(await weekConfig(db, id)).toEqual(imposed());
  });

  test("refus de validation", async () => {
    const { db, ws } = await seed(1);
    const id = ws[0]!.id;
    const bad = (c: unknown) => setWeekConfig(db, id, c as WeekConfig);
    await expect(bad({ ...imposed(), games: imposed().games.slice(1) })).rejects.toBeInstanceOf(InvalidGamesError);
    await expect(bad({ ...imposed(), games: imposed().games.map((g) => ({ ...g, number: 1 })) })).rejects.toBeInstanceOf(InvalidGamesError);
    await expect(bad({ ...imposed(), games: imposed().games.map((g) => ({ ...g, mode: "XX" })) })).rejects.toBeInstanceOf(InvalidModeError);
    await expect(bad({ ...imposed(), games: imposed().games.map((g) => ({ ...g, stage: "nope" })) })).rejects.toBeInstanceOf(InvalidStageError);
    await expect(bad({ ...pickban(), game0Stage: "nope" })).rejects.toBeInstanceOf(InvalidStageError);
    await expect(bad({ ...pickban(), bansPerTurn: 4 })).rejects.toBeInstanceOf(InvalidBansPerTurnError);
    await expect(bad({ ...pickban(), bansPerTurn: -1 })).rejects.toBeInstanceOf(InvalidBansPerTurnError);
    await expect(bad({ ...pickban(), pools: [{ mode: "SZ", allStages: true }] })).rejects.toBeInstanceOf(MissingPoolError);
    await expect(
      bad({ ...pickban(), pools: [{ mode: "SZ", allStages: true }, { mode: "TC", allStages: false, stages: [] }] }),
    ).rejects.toBeInstanceOf(MissingPoolError);
    await expect(
      bad({ ...pickban(), pools: [{ mode: "SZ", allStages: true }, { mode: "TC", allStages: false, stages: ["nope"] }] }),
    ).rejects.toBeInstanceOf(InvalidStageError);
    expect(await weekConfig(db, id)).toBeNull();
  });

  test("WeekLockedError si un match est in_progress", async () => {
    const { db, ws } = await seed(1);
    const id = ws[0]!.id;
    const [m] = await db.select().from(matches).where(eq(matches.weekId, id));
    await db.update(matches).set({ status: "scheduled" }).where(eq(matches.id, m!.id));
    await setWeekConfig(db, id, imposed());
    await db.update(matches).set({ status: "in_progress" }).where(eq(matches.id, m!.id));
    await expect(setWeekConfig(db, id, pickban())).rejects.toBeInstanceOf(WeekLockedError);
    expect(await weekConfig(db, id)).toEqual(imposed());
  });

  test("setSeasonWeekConfig sur 3 divisions, statut, et refus atomique", async () => {
    const { db, season, ws } = await seed(3);
    expect(await setSeasonWeekConfig(db, season.id, 1, imposed())).toBe(3);
    for (const w of ws.filter((w) => w.index === 1)) expect(await weekConfig(db, w.id)).toEqual(imposed());

    const status = await seasonWeeksConfigStatus(db, season.id);
    expect(status[0]).toMatchObject({ index: 1, kind: "regular", state: "configured" });
    expect(status[1]).toMatchObject({ index: 2, state: "missing" });

    const w2 = ws.filter((w) => w.index === 2);
    await setWeekConfig(db, w2[0]!.id, imposed());
    expect((await seasonWeeksConfigStatus(db, season.id))[1]!.state).toBe("partial");

    const [m] = await db.select().from(matches).where(eq(matches.weekId, w2[2]!.id));
    await db.update(matches).set({ status: "in_progress" }).where(eq(matches.id, m!.id));
    await expect(setSeasonWeekConfig(db, season.id, 2, pickban())).rejects.toBeInstanceOf(WeekLockedError);
    expect(await weekConfig(db, w2[0]!.id)).toEqual(imposed());
    expect(await weekConfig(db, w2[1]!.id)).toBeNull();
  });
});
