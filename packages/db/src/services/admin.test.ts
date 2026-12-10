import { eq } from "drizzle-orm";
import { describe, expect, test } from "vitest";
import { createTestDb } from "@splat-league/db/test";
import { divisionStaff, divisions, matches, organizations, seasonTeams, seasons, teams, users, weeks } from "../schema";
import { ScheduleExistsError, SeasonNotEditableError, generateDivisionSchedule } from "./season";
import {
  DivisionNotEmptyError, InvalidSettingError, InvalidTimezoneError, InvalidTransitionError, NotAMondayError,
  RankTakenError, ScheduleStartedError, SeasonNotReadyError, TimezoneLockedError, UserNotFoundError,
  clearDivisionSchedule, createDivision, createLeague, createSeason, deleteDivision, listDivisionStaff, listLeagues,
  organizationSettings, searchUsers, seasonAdminOverview, setDivisionStaff, setSeasonStatus, updateDivision,
  updateOrganizationSettings, updateSeason,
} from "./admin";

async function seed() {
  const db = await createTestDb();
  const [org] = await db.insert(organizations).values({ discordGuildId: "g1", name: "Org" }).returning();
  const league = await createLeague(db, { organizationId: org!.id, name: "L" });
  const season = await createSeason(db, { leagueId: league.id, name: "S1", firstMonday: "2027-01-04", catchupWeeks: 1 });
  return { db, org: org!, league, season };
}

async function addTeams(db: Awaited<ReturnType<typeof createTestDb>>, orgId: string, seasonId: string, divisionId: string | null, n: number) {
  for (let i = 0; i < n; i++) {
    const [t] = await db.insert(teams).values({ organizationId: orgId, name: `T${Math.random()}` }).returning();
    await db.insert(seasonTeams).values({ organizationId: orgId, seasonId, teamId: t!.id, divisionId });
  }
}

describe("organisation", () => {
  test("nominal + lecture", async () => {
    const { db, org } = await seed();
    const row = await updateOrganizationSettings(db, org.id, {
      name: "N", timezone: "America/Montreal", pickbanTimeoutSec: 60, adminRoleId: "123", staffChannelId: null,
    });
    expect(row).toMatchObject({ name: "N", timezone: "America/Montreal", pickbanTimeoutSec: 60, adminRoleId: "123" });
    expect(await organizationSettings(db, org.id)).toEqual(row);
  });
  test("erreurs de validation", async () => {
    const { db, org } = await seed();
    await expect(updateOrganizationSettings(db, org.id, { timezone: "Mars/Olympus" })).rejects.toBeInstanceOf(InvalidTimezoneError);
    for (const v of [29, 601, 60.5]) {
      await expect(updateOrganizationSettings(db, org.id, { pickbanTimeoutSec: v })).rejects.toBeInstanceOf(InvalidSettingError);
    }
    await expect(updateOrganizationSettings(db, org.id, { staffRoleId: "abc" })).rejects.toBeInstanceOf(InvalidSettingError);
  });
  test("fuseau verrouillé en registration/running", async () => {
    const { db, org, season } = await seed();
    await updateOrganizationSettings(db, org.id, { timezone: "Europe/Berlin" });
    await setSeasonStatus(db, season.id, "registration");
    await expect(updateOrganizationSettings(db, org.id, { timezone: "Asia/Tokyo" })).rejects.toBeInstanceOf(TimezoneLockedError);
    await updateOrganizationSettings(db, org.id, { name: "ok" });
  });
});

describe("ligue et saisons", () => {
  test("listLeagues / createSeason draft", async () => {
    const { db, org, league, season } = await seed();
    expect(await listLeagues(db, org.id)).toHaveLength(1);
    expect(season).toMatchObject({ status: "draft", leagueId: league.id, organizationId: org.id });
  });
  test("createSeason refuse non-lundi et catchup invalide", async () => {
    const { db, league } = await seed();
    await expect(createSeason(db, { leagueId: league.id, name: "x", firstMonday: "2027-01-05", catchupWeeks: 1 })).rejects.toBeInstanceOf(NotAMondayError);
    await expect(createSeason(db, { leagueId: league.id, name: "x", firstMonday: "2027-01-04", catchupWeeks: 3 })).rejects.toBeInstanceOf(InvalidSettingError);
  });
  test("updateSeason : name toujours, dates seulement sans calendrier", async () => {
    const { db, org, season } = await seed();
    const d = await createDivision(db, { seasonId: season.id, name: "D1", rank: 1 });
    await addTeams(db, org.id, season.id, d.id, 2);
    expect((await updateSeason(db, season.id, { firstMonday: "2027-01-11", catchupWeeks: 2 })).catchupWeeks).toBe(2);
    await generateDivisionSchedule(db, d.id);
    expect((await updateSeason(db, season.id, { name: "Renamed" })).name).toBe("Renamed");
    await expect(updateSeason(db, season.id, { catchupWeeks: 1 })).rejects.toBeInstanceOf(ScheduleExistsError);
    await expect(updateSeason(db, season.id, { firstMonday: "2027-01-18" })).rejects.toBeInstanceOf(ScheduleExistsError);
  });
  test("transitions permises", async () => {
    const { db, org, season } = await seed();
    const d = await createDivision(db, { seasonId: season.id, name: "D1", rank: 1 });
    await addTeams(db, org.id, season.id, d.id, 2);
    await generateDivisionSchedule(db, d.id);
    expect((await setSeasonStatus(db, season.id, "registration")).status).toBe("registration");
    expect((await setSeasonStatus(db, season.id, "draft")).status).toBe("draft");
    await setSeasonStatus(db, season.id, "registration");
    expect((await setSeasonStatus(db, season.id, "running")).status).toBe("running");
  });
  test("transitions interdites", async () => {
    const { db, season } = await seed();
    await expect(setSeasonStatus(db, season.id, "running")).rejects.toBeInstanceOf(InvalidTransitionError);
    await expect(setSeasonStatus(db, season.id, "finished")).rejects.toBeInstanceOf(InvalidTransitionError);
    await db.update(seasons).set({ status: "running" }).where(eq(seasons.id, season.id));
    await expect(setSeasonStatus(db, season.id, "finished")).rejects.toBeInstanceOf(InvalidTransitionError);
  });
  test("registration → running refusée : 3 conditions", async () => {
    const { db, org, season } = await seed();
    await setSeasonStatus(db, season.id, "registration");
    await expect(setSeasonStatus(db, season.id, "running")).rejects.toMatchObject({ name: "SeasonNotReadyError", missing: ["no division"] });
    const d = await createDivision(db, { seasonId: season.id, name: "D1", rank: 1 });
    await addTeams(db, org.id, season.id, d.id, 1);
    const e = await setSeasonStatus(db, season.id, "running").catch((x) => x);
    expect(e).toBeInstanceOf(SeasonNotReadyError);
    expect(e.missing).toHaveLength(2); // pas de calendrier + < 2 équipes
    await addTeams(db, org.id, season.id, d.id, 1);
    const e2 = await setSeasonStatus(db, season.id, "running").catch((x) => x);
    expect(e2.missing).toHaveLength(1); // calendrier manquant seul
    await generateDivisionSchedule(db, d.id);
    await addTeams(db, org.id, season.id, null, 1); // équipe sans division : ne bloque pas
    await setSeasonStatus(db, season.id, "running");
  });
  test("seasonAdminOverview", async () => {
    const { db, org, season } = await seed();
    const d2 = await createDivision(db, { seasonId: season.id, name: "D2", rank: 2 });
    const d1 = await createDivision(db, { seasonId: season.id, name: "D1", rank: 1 });
    await addTeams(db, org.id, season.id, d1.id, 3);
    await addTeams(db, org.id, season.id, null, 2);
    await generateDivisionSchedule(db, d1.id);
    const o = await seasonAdminOverview(db, season.id);
    expect(o.divisions.map((x) => x.division.id)).toEqual([d1.id, d2.id]);
    expect(o.divisions[0]).toMatchObject({ teamCount: 3, hasSchedule: true, matchesByStatus: { unscheduled: 3 } });
    expect(o.divisions[1]).toMatchObject({ teamCount: 0, hasSchedule: false, matchesByStatus: {} });
    expect(o.unplacedTeamCount).toBe(2);
    expect(o.league.id).toBe(season.leagueId);
  });
});

describe("divisions", () => {
  test("createDivision : nominal, rang pris, saison non éditable", async () => {
    const { db, season } = await seed();
    const d = await createDivision(db, { seasonId: season.id, name: "D1", rank: 1 });
    expect(d.organizationId).toBe(season.organizationId);
    await expect(createDivision(db, { seasonId: season.id, name: "X", rank: 1 })).rejects.toBeInstanceOf(RankTakenError);
    await db.update(seasons).set({ status: "running" }).where(eq(seasons.id, season.id));
    await expect(createDivision(db, { seasonId: season.id, name: "X", rank: 2 })).rejects.toBeInstanceOf(SeasonNotEditableError);
  });
  test("updateDivision", async () => {
    const { db, season } = await seed();
    const d1 = await createDivision(db, { seasonId: season.id, name: "D1", rank: 1 });
    await createDivision(db, { seasonId: season.id, name: "D2", rank: 2 });
    expect((await updateDivision(db, d1.id, { rank: 3, name: "N" }))).toMatchObject({ rank: 3, name: "N" });
    await expect(updateDivision(db, d1.id, { rank: 2 })).rejects.toBeInstanceOf(RankTakenError);
    await db.update(seasons).set({ status: "running" }).where(eq(seasons.id, season.id));
    await expect(updateDivision(db, d1.id, { rank: 5 })).rejects.toBeInstanceOf(SeasonNotEditableError);
    expect((await updateDivision(db, d1.id, { name: "Late" })).name).toBe("Late");
  });
  test("deleteDivision", async () => {
    const { db, org, season } = await seed();
    const empty = await createDivision(db, { seasonId: season.id, name: "E", rank: 1 });
    await deleteDivision(db, empty.id);
    expect(await db.select().from(divisions)).toHaveLength(0);
    const withTeam = await createDivision(db, { seasonId: season.id, name: "T", rank: 1 });
    await addTeams(db, org.id, season.id, withTeam.id, 2);
    await expect(deleteDivision(db, withTeam.id)).rejects.toBeInstanceOf(DivisionNotEmptyError);
    await db.update(seasonTeams).set({ divisionId: null });
    await generateDivisionSchedule(db, withTeam.id).catch(() => {});
    const withWeeks = await createDivision(db, { seasonId: season.id, name: "W", rank: 2 });
    await addTeams(db, org.id, season.id, withWeeks.id, 2);
    await generateDivisionSchedule(db, withWeeks.id);
    await db.update(seasonTeams).set({ divisionId: null });
    await expect(deleteDivision(db, withWeeks.id)).rejects.toBeInstanceOf(DivisionNotEmptyError);
  });
  test("clearDivisionSchedule puis régénération", async () => {
    const { db, org, season } = await seed();
    const d = await createDivision(db, { seasonId: season.id, name: "D", rank: 1 });
    await addTeams(db, org.id, season.id, d.id, 4);
    await generateDivisionSchedule(db, d.id);
    expect(await clearDivisionSchedule(db, d.id)).toEqual({ weeks: 4, matches: 6 });
    expect(await db.select().from(weeks)).toHaveLength(0);
    expect(await generateDivisionSchedule(db, d.id)).toEqual({ weeks: 4, matches: 6 });
  });
  test("clearDivisionSchedule refusé : match avancé ou saison running", async () => {
    const { db, org, season } = await seed();
    const d = await createDivision(db, { seasonId: season.id, name: "D", rank: 1 });
    await addTeams(db, org.id, season.id, d.id, 2);
    await generateDivisionSchedule(db, d.id);
    await db.update(matches).set({ status: "scheduled", scheduledAt: new Date() });
    await expect(clearDivisionSchedule(db, d.id)).rejects.toBeInstanceOf(ScheduleStartedError);
    await db.update(seasons).set({ status: "running" }).where(eq(seasons.id, season.id));
    await expect(clearDivisionSchedule(db, d.id)).rejects.toBeInstanceOf(SeasonNotEditableError);
  });
});

describe("référents", () => {
  test("setDivisionStaff remplace, divisionStaff liste, inconnus refusés", async () => {
    const { db, season } = await seed();
    const d = await createDivision(db, { seasonId: season.id, name: "D", rank: 1 });
    const [a, b] = await db
      .insert(users)
      .values([{ discordId: "1", discordUsername: "alice" }, { discordId: "2", discordUsername: "Bob" }])
      .returning();
    await setDivisionStaff(db, d.id, [a!.id, b!.id]);
    expect(await listDivisionStaff(db, d.id)).toEqual([
      { userId: a!.id, discordId: "1", discordUsername: "alice" },
      { userId: b!.id, discordId: "2", discordUsername: "Bob" },
    ]);
    await setDivisionStaff(db, d.id, [b!.id]);
    expect(await listDivisionStaff(db, d.id)).toHaveLength(1);
    await expect(setDivisionStaff(db, d.id, [a!.id, "00000000-0000-0000-0000-000000000000"])).rejects.toBeInstanceOf(UserNotFoundError);
    expect(await db.select().from(divisionStaff)).toHaveLength(1);
  });
  test("searchUsers insensible à la casse, limite", async () => {
    const { db, org } = await seed();
    await db.insert(users).values([
      { discordId: "1", discordUsername: "Alice" }, { discordId: "2", discordUsername: "malice" }, { discordId: "3", discordUsername: "bob" },
    ]);
    expect((await searchUsers(db, org.id, "ALI")).map((u) => u.discordUsername)).toEqual(["Alice", "malice"]);
    expect(await searchUsers(db, org.id, "ali", 1)).toHaveLength(1);
  });
});
