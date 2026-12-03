import { eq } from "drizzle-orm";
import { describe, expect, test } from "vitest";
import { createTestDb } from "@splat-league/db/test";
import { divisions, leagues, matches, organizations, seasonTeams, seasons, teams, weeks } from "../schema";
import {
  DivisionNotFoundError, NotEnoughTeamsError, ScheduleExistsError, SeasonNotEditableError, generateDivisionSchedule,
} from "./season";

async function seed(nTeams: number, status: "draft" | "registration" | "running" = "registration") {
  const db = await createTestDb();
  const [org] = await db.insert(organizations).values({ discordGuildId: "g1", name: "Org" }).returning();
  const [league] = await db.insert(leagues).values({ organizationId: org!.id, name: "L" }).returning();
  const [season] = await db
    .insert(seasons)
    .values({ organizationId: org!.id, leagueId: league!.id, name: "S1", firstMonday: "2027-01-04", status })
    .returning();
  const [div] = await db
    .insert(divisions)
    .values({ organizationId: org!.id, seasonId: season!.id, rank: 1, name: "D1" })
    .returning();
  for (let i = 0; i < nTeams; i++) {
    const [t] = await db.insert(teams).values({ organizationId: org!.id, name: `T${i}` }).returning();
    await db
      .insert(seasonTeams)
      .values({ organizationId: org!.id, seasonId: season!.id, teamId: t!.id, divisionId: div!.id });
  }
  return { db, org: org!, div: div! };
}

describe("generateDivisionSchedule", () => {
  test("5 équipes, catchup 1 → 6 semaines, 10 matchs, organization_id correct", async () => {
    const { db, org, div } = await seed(5);
    expect(await generateDivisionSchedule(db, div.id)).toEqual({ weeks: 6, matches: 10 });
    const ws = await db.select().from(weeks).where(eq(weeks.divisionId, div.id));
    expect(ws.map((w) => w.kind).sort()).toEqual(["catchup", ...Array(5).fill("regular")]);
    expect(ws.every((w) => w.organizationId === org.id && w.mapMode === "imposed")).toBe(true);
    const ms = await db.select().from(matches).where(eq(matches.divisionId, div.id));
    expect(ms).toHaveLength(10);
    expect(ms.every((m) => m.organizationId === org.id && m.status === "unscheduled" && m.weekId === m.originalWeekId)).toBe(true);
  });

  test("second appel → ScheduleExistsError, aucune ligne en plus", async () => {
    const { db, div } = await seed(4);
    await generateDivisionSchedule(db, div.id);
    await expect(generateDivisionSchedule(db, div.id)).rejects.toBeInstanceOf(ScheduleExistsError);
    expect(await db.select().from(weeks)).toHaveLength(4);
    expect(await db.select().from(matches)).toHaveLength(6);
  });

  test("saison running → refus", async () => {
    const { db, div } = await seed(4, "running");
    await expect(generateDivisionSchedule(db, div.id)).rejects.toBeInstanceOf(SeasonNotEditableError);
    expect(await db.select().from(weeks)).toHaveLength(0);
  });

  test("moins de 2 équipes → NotEnoughTeamsError, aucune semaine écrite", async () => {
    for (const n of [0, 1]) {
      const { db, div } = await seed(n);
      await expect(generateDivisionSchedule(db, div.id)).rejects.toBeInstanceOf(NotEnoughTeamsError);
      expect(await db.select().from(weeks)).toHaveLength(0);
      expect(await db.select().from(matches)).toHaveLength(0);
    }
  });

  test("division inconnue → DivisionNotFoundError, aucune semaine écrite", async () => {
    const { db } = await seed(2);
    await expect(generateDivisionSchedule(db, "00000000-0000-0000-0000-000000000000")).rejects.toBeInstanceOf(DivisionNotFoundError);
    expect(await db.select().from(weeks)).toHaveLength(0);
  });
});
