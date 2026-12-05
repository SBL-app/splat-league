import { eq } from "drizzle-orm";
import { describe, expect, test } from "vitest";
import { createTestDb } from "@splat-league/db/test";
import { divisions, inGameNames, leagues, organizations, rosterEntries, seasons, users, weeks } from "../schema";
import { NotCaptainError, assertCaptain, captainSide } from "./captain";
import {
  AlreadyInTeamError, AlreadyRegisteredError, LastCaptainError, MissingInGameNameError, NotAMemberError,
  RegistrationClosedError, TeamNameTakenError, createTeamForSeason, myTeams, registerTeamForSeason, rosterPhase,
  seasonRosterPhase, setCaptain, teamRoster,
} from "./teams";

const now = new Date("2027-01-01T10:00:00Z");
const past = new Date("2026-12-01T00:00:00Z");

async function seed() {
  const db = await createTestDb();
  const [org] = await db.insert(organizations).values({ discordGuildId: "g1", name: "Org" }).returning();
  const [league] = await db.insert(leagues).values({ organizationId: org!.id, name: "L" }).returning();
  const mkSeason = async (name: string, firstMonday: string, status: "draft" | "registration" | "running" | "finished") =>
    (await db.insert(seasons).values({ organizationId: org!.id, leagueId: league!.id, name, firstMonday, status }).returning())[0]!;
  let n = 0;
  const mkUser = async (withName = true) => {
    const [u] = await db.insert(users).values({ discordId: `d${++n}`, discordUsername: `user${n}` }).returning();
    if (withName) await db.insert(inGameNames).values({ userId: u!.id, name: `ign${n}`, validFrom: past });
    return u!;
  };
  return { db, org: org!, mkSeason, mkUser };
}

describe("rosterPhase", () => {
  const start = new Date("2027-01-04T00:00:00Z");
  test("registration → building", () => expect(rosterPhase({ status: "registration" }, start, now)).toBe("building"));
  test("running avant / à partir du début de semaine 1", () => {
    expect(rosterPhase({ status: "running" }, start, new Date(start.getTime() - 1))).toBe("locked");
    expect(rosterPhase({ status: "running" }, start, start)).toBe("in_season");
  });
  test("draft, finished → closed", () => {
    expect(rosterPhase({ status: "draft" }, start, now)).toBe("closed");
    expect(rosterPhase({ status: "finished" }, start, now)).toBe("closed");
  });
});

describe("seasonRosterPhase", () => {
  test("sans semaines : first_monday dans le fuseau de l'organisation", async () => {
    const { db, mkSeason } = await seed();
    const s = await mkSeason("S", "2027-01-04", "running");
    expect(await seasonRosterPhase(db, s.id, new Date("2027-01-03T22:59:59Z"))).toBe("locked");
    expect(await seasonRosterPhase(db, s.id, new Date("2027-01-03T23:00:00Z"))).toBe("in_season");
  });
  test("avec semaines : plus précoce semaine 1", async () => {
    const { db, org, mkSeason } = await seed();
    const s = await mkSeason("S", "2027-01-04", "running");
    for (const [rank, d] of [[1, "2027-01-11T00:00:00Z"], [2, "2027-01-18T00:00:00Z"]] as const) {
      const [dv] = await db.insert(divisions).values({ organizationId: org.id, seasonId: s.id, rank, name: `D${rank}` }).returning();
      await db.insert(weeks).values({
        organizationId: org.id, divisionId: dv!.id, index: 1, startsAt: new Date(d), endsAt: new Date(d), kind: "regular",
      });
    }
    expect(await seasonRosterPhase(db, s.id, new Date("2027-01-10T23:59:59Z"))).toBe("locked");
    expect(await seasonRosterPhase(db, s.id, new Date("2027-01-11T00:00:00Z"))).toBe("in_season");
  });
});

describe("createTeamForSeason", () => {
  test("nominal : team, season_team sans division, capitaine", async () => {
    const { db, org, mkSeason, mkUser } = await seed();
    const s = await mkSeason("S", "2027-02-01", "registration");
    const u = await mkUser();
    const r = await createTeamForSeason(db, { seasonId: s.id, name: "  Les Calmars ", captainUserId: u.id, now });
    const roster = await teamRoster(db, r.seasonTeamId);
    expect(roster.team.name).toBe("Les Calmars");
    expect(roster.team.organizationId).toBe(org.id);
    expect(roster.division).toBeNull();
    expect(roster.members).toMatchObject([{ userId: u.id, inGameName: expect.stringContaining("ign"), isCaptain: true }]);
    await assertCaptain(db, u.id, r.seasonTeamId);
  });
  test("nom pris à la casse près", async () => {
    const { db, mkSeason, mkUser } = await seed();
    const s = await mkSeason("S", "2027-02-01", "registration");
    await createTeamForSeason(db, { seasonId: s.id, name: "Calmars", captainUserId: (await mkUser()).id, now });
    await expect(
      createTeamForSeason(db, { seasonId: s.id, name: "cALMARS", captainUserId: (await mkUser()).id, now }),
    ).rejects.toBeInstanceOf(TeamNameTakenError);
  });
  test("capitaine sans pseudo", async () => {
    const { db, mkSeason, mkUser } = await seed();
    const s = await mkSeason("S", "2027-02-01", "registration");
    await expect(
      createTeamForSeason(db, { seasonId: s.id, name: "Calmars", captainUserId: (await mkUser(false)).id, now }),
    ).rejects.toBeInstanceOf(MissingInGameNameError);
  });
  test("capitaine déjà dans une équipe", async () => {
    const { db, mkSeason, mkUser } = await seed();
    const s = await mkSeason("S", "2027-02-01", "registration");
    const u = await mkUser();
    await createTeamForSeason(db, { seasonId: s.id, name: "A1", captainUserId: u.id, now });
    await expect(createTeamForSeason(db, { seasonId: s.id, name: "B2", captainUserId: u.id, now })).rejects.toBeInstanceOf(AlreadyInTeamError);
  });
  test("inscriptions fermées", async () => {
    const { db, mkSeason, mkUser } = await seed();
    const s = await mkSeason("S", "2027-02-01", "running");
    await expect(
      createTeamForSeason(db, { seasonId: s.id, name: "Calmars", captainUserId: (await mkUser()).id, now }),
    ).rejects.toBeInstanceOf(RegistrationClosedError);
  });
});

describe("registerTeamForSeason", () => {
  async function withHistory() {
    const ctx = await seed();
    const { db, mkSeason, mkUser } = ctx;
    const s1 = await mkSeason("S1", "2026-09-07", "finished");
    const s2 = await mkSeason("S2", "2027-02-01", "registration");
    // S1 est finished : on crée l'équipe en la passant temporairement en registration.
    await db.update(seasons).set({ status: "registration" }).where(eq(seasons.id, s1.id));
    const cap = await mkUser();
    const { teamId, seasonTeamId } = await createTeamForSeason(db, { seasonId: s1.id, name: "Calmars", captainUserId: cap.id, now });
    const members = { noName: await mkUser(false), busy: await mkUser(), ok: await mkUser() };
    for (const u of Object.values(members)) {
      await db.insert(rosterEntries).values({ organizationId: ctx.org.id, seasonId: s1.id, seasonTeamId, userId: u.id });
    }
    await db.update(seasons).set({ status: "finished" }).where(eq(seasons.id, s1.id));
    return { ...ctx, s1, s2, cap, teamId, seasonTeamId, members };
  }

  test("avec copie : un ignoré par raison", async () => {
    const c = await withHistory();
    const { db } = c;
    await createTeamForSeason(db, { seasonId: c.s2.id, name: "Autre", captainUserId: c.members.busy.id, now });
    const r = await registerTeamForSeason(db, { teamId: c.teamId, seasonId: c.s2.id, byUserId: c.cap.id, copyPreviousRoster: true, now });
    expect(r.skipped).toEqual(expect.arrayContaining([
      { userId: c.members.noName.id, reason: "NO_IN_GAME_NAME" },
      { userId: c.members.busy.id, reason: "ALREADY_IN_TEAM" },
    ]));
    const roster = await teamRoster(db, r.seasonTeamId);
    expect(roster.members.map((m) => m.userId).sort()).toEqual([c.cap.id, c.members.ok.id].sort());
    expect(roster.members.find((m) => m.userId === c.cap.id)!.isCaptain).toBe(true);
  });
  test("ROSTER_FULL au-delà de 8", async () => {
    const c = await withHistory();
    const { db, org } = c;
    // 4 membres dont 1 sans pseudo → 3 éligibles + 7 = 10 éligibles, soit 2 au-delà de 8.
    for (let i = 0; i < 7; i++) {
      const u = await c.mkUser();
      await db.insert(rosterEntries).values({ organizationId: org.id, seasonId: c.s1.id, seasonTeamId: c.seasonTeamId, userId: u.id });
    }
    const r = await registerTeamForSeason(db, { teamId: c.teamId, seasonId: c.s2.id, byUserId: c.cap.id, copyPreviousRoster: true, now });
    expect(r.skipped.filter((s) => s.reason === "ROSTER_FULL")).toHaveLength(2);
    expect((await teamRoster(db, r.seasonTeamId)).members).toHaveLength(8);
  });
  test("sans copie : seul le demandeur", async () => {
    const c = await withHistory();
    const r = await registerTeamForSeason(c.db, { teamId: c.teamId, seasonId: c.s2.id, byUserId: c.cap.id, copyPreviousRoster: false, now });
    expect(r.skipped).toEqual([]);
    expect((await teamRoster(c.db, r.seasonTeamId)).members.map((m) => m.userId)).toEqual([c.cap.id]);
  });
  test("non-capitaine refusé ; déjà inscrite refusé", async () => {
    const c = await withHistory();
    await expect(
      registerTeamForSeason(c.db, { teamId: c.teamId, seasonId: c.s2.id, byUserId: c.members.ok.id, copyPreviousRoster: false, now }),
    ).rejects.toBeInstanceOf(NotCaptainError);
    const input = { teamId: c.teamId, seasonId: c.s2.id, byUserId: c.cap.id, copyPreviousRoster: false, now };
    await registerTeamForSeason(c.db, input);
    await expect(registerTeamForSeason(c.db, input)).rejects.toBeInstanceOf(AlreadyRegisteredError);
  });
  test("myTeams : réinscriptible puis équipe courante", async () => {
    const c = await withHistory();
    let r = await myTeams(c.db, c.cap.id, c.org.id);
    expect(r.current).toEqual([]);
    expect(r.reregistrable).toMatchObject([{ teamId: c.teamId, lastSeasonTeamId: c.seasonTeamId }]);
    await registerTeamForSeason(c.db, { teamId: c.teamId, seasonId: c.s2.id, byUserId: c.cap.id, copyPreviousRoster: false, now });
    r = await myTeams(c.db, c.cap.id, c.org.id);
    expect(r.current).toMatchObject([{ teamId: c.teamId, isCaptain: true, seasonStatus: "registration" }]);
    expect(r.reregistrable).toEqual([]);
  });
});

describe("setCaptain / captainSide", () => {
  test("promotion puis retrait du dernier refusé", async () => {
    const { db, org, mkSeason, mkUser } = await seed();
    const s = await mkSeason("S", "2027-02-01", "registration");
    const a = await mkUser();
    const b = await mkUser();
    const outsider = await mkUser();
    const { seasonTeamId } = await createTeamForSeason(db, { seasonId: s.id, name: "Calmars", captainUserId: a.id, now });
    await db.insert(rosterEntries).values({ organizationId: org.id, seasonId: s.id, seasonTeamId, userId: b.id });

    await expect(setCaptain(db, { seasonTeamId, targetUserId: a.id, isCaptain: false, byUserId: b.id })).rejects.toBeInstanceOf(NotCaptainError);
    await expect(setCaptain(db, { seasonTeamId, targetUserId: outsider.id, isCaptain: true, byUserId: a.id })).rejects.toBeInstanceOf(NotAMemberError);
    await setCaptain(db, { seasonTeamId, targetUserId: b.id, isCaptain: true, byUserId: a.id });
    await setCaptain(db, { seasonTeamId, targetUserId: a.id, isCaptain: false, byUserId: b.id });
    await expect(setCaptain(db, { seasonTeamId, targetUserId: b.id, isCaptain: false, byUserId: b.id })).rejects.toBeInstanceOf(LastCaptainError);
    await assertCaptain(db, b.id, seasonTeamId);
    await expect(assertCaptain(db, a.id, seasonTeamId)).rejects.toBeInstanceOf(NotCaptainError);

    const other = await createTeamForSeason(db, { seasonId: s.id, name: "Poulpes", captainUserId: outsider.id, now });
    expect(await captainSide(db, b.id, { teamAId: seasonTeamId, teamBId: other.seasonTeamId })).toBe("A");
    expect(await captainSide(db, outsider.id, { teamAId: seasonTeamId, teamBId: other.seasonTeamId })).toBe("B");
    expect(await captainSide(db, a.id, { teamAId: seasonTeamId, teamBId: other.seasonTeamId })).toBeNull();
  });
});
