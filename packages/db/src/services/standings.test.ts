import { describe, expect, test } from "vitest";
import { createTestDb } from "@splat-league/db/test";
import { divisions, games, leagues, matches, organizations, seasonTeams, seasons, teams, users, weeks } from "../schema";
import { divisionStandings, listSeasonsWithDivisions, organizationByGuildId, upsertDiscordUser, userById } from "./standings";

async function seed() {
  const db = await createTestDb();
  const [org] = await db.insert(organizations).values({ discordGuildId: "g1", name: "Org" }).returning();
  const organizationId = org!.id;
  const [league] = await db.insert(leagues).values({ organizationId, name: "L" }).returning();
  const [season] = await db
    .insert(seasons)
    .values({ organizationId, leagueId: league!.id, name: "S1", firstMonday: "2027-01-04", status: "running" })
    .returning();
  const [div] = await db.insert(divisions).values({ organizationId, seasonId: season!.id, rank: 1, name: "D1" }).returning();
  const [week] = await db
    .insert(weeks)
    .values({ organizationId, divisionId: div!.id, index: 1, startsAt: new Date("2027-01-04"), endsAt: new Date("2027-01-11") })
    .returning();
  const st: Record<string, string> = {};
  for (const name of ["Alpha", "Bravo", "Charlie"]) {
    const [t] = await db.insert(teams).values({ organizationId, name }).returning();
    const [s] = await db
      .insert(seasonTeams)
      .values({ organizationId, seasonId: season!.id, teamId: t!.id, divisionId: div!.id })
      .returning();
    st[name] = s!.id;
  }
  /** Match a vs b ; `winners` = vainqueurs des manches 1..n ; forfait si `forfeit` est fourni. */
  const match = async (a: string, b: string, kind: "regular" | "playoff", winners: ("A" | "B")[], forfeit?: "A" | "B") => {
    const playoff = kind === "playoff";
    const [m] = await db
      .insert(matches)
      .values({
        organizationId, divisionId: div!.id, weekId: week!.id, originalWeekId: week!.id,
        teamAId: st[a]!, teamBId: st[b]!, kind, status: forfeit ? "forfeit" : "validated", forfeitLoser: forfeit,
        playoffRound: playoff ? 1 : null, playoffPosition: playoff ? 0 : null,
      })
      .returning();
    if (winners.length) {
      await db.insert(games).values(
        winners.map((winner, i) => ({ organizationId, matchId: m!.id, number: i + 1, mode: "SZ" as const, stage: "x", winner })),
      );
    }
  };
  return { db, org: org!, season: season!, div: div!, match };
}

describe("divisionStandings", () => {
  test("match validé, forfait et playoffs ignorés", async () => {
    const { db, div, match } = await seed();
    await match("Alpha", "Bravo", "regular", ["A", "A", "A", "A"]);
    await match("Bravo", "Charlie", "regular", [], "A"); // Bravo perd par forfait
    await match("Charlie", "Alpha", "playoff", ["A", "A", "A", "A"]);
    const res = await divisionStandings(db, div.id);
    expect(res!.division).toEqual({ id: div.id, name: "D1", rank: 1 });
    expect(res!.season).toMatchObject({ name: "S1", status: "running" });
    const by = Object.fromEntries(res!.rows.map((r) => [r.teamName, r]));
    expect(by.Alpha).toMatchObject({ played: 1, wins: 1, points: 3 });
    expect(by.Bravo).toMatchObject({ played: 2, wins: 0, losses: 2 });
    expect(by.Charlie).toMatchObject({ played: 1, wins: 1 });
    expect(res!.rows.at(-1)!.teamName).toBe("Bravo");
  });

  test("division sans match : toutes les équipes à zéro, rang partagé", async () => {
    const { db, div } = await seed();
    const res = await divisionStandings(db, div.id);
    expect(res!.rows).toHaveLength(3);
    expect(res!.rows.every((r) => r.played === 0 && r.rank === 1)).toBe(true);
  });

  test("division inexistante → null", async () => {
    const { db } = await seed();
    expect(await divisionStandings(db, "00000000-0000-0000-0000-000000000000")).toBeNull();
  });
});

describe("listSeasonsWithDivisions", () => {
  test("plus récente d'abord, divisions triées par rang, autre organisation exclue", async () => {
    const { db, org, season } = await seed();
    const [league] = await db.select().from(leagues);
    await db.insert(divisions).values({ organizationId: org.id, seasonId: season.id, rank: 2, name: "D2" });
    await db.insert(seasons).values({ organizationId: org.id, leagueId: league!.id, name: "S2", firstMonday: "2027-06-07" });
    const [other] = await db.insert(organizations).values({ discordGuildId: "g2", name: "Autre" }).returning();
    const [l2] = await db.insert(leagues).values({ organizationId: other!.id, name: "L" }).returning();
    await db.insert(seasons).values({ organizationId: other!.id, leagueId: l2!.id, name: "X", firstMonday: "2028-01-03" });
    const res = await listSeasonsWithDivisions(db, org.id);
    expect(res.map((s) => s.name)).toEqual(["S2", "S1"]);
    expect(res[0]!.divisions).toEqual([]);
    expect(res[1]!.divisions.map((d) => d.name)).toEqual(["D1", "D2"]);
  });
});

describe("upsertDiscordUser", () => {
  test("idempotent, met à jour le pseudo", async () => {
    const db = await createTestDb();
    const a = await upsertDiscordUser(db, { discordId: "42", discordUsername: "ancien" });
    const b = await upsertDiscordUser(db, { discordId: "42", discordUsername: "nouveau" });
    expect(b.id).toBe(a.id);
    const rows = await db.select().from(users);
    expect(rows).toHaveLength(1);
    expect(rows[0]!.discordUsername).toBe("nouveau");
    expect(await userById(db, a.id)).toEqual({ id: a.id, discordUsername: "nouveau" });
    expect(await userById(db, "00000000-0000-0000-0000-000000000000")).toBeNull();
  });
});

describe("organizationByGuildId", () => {
  test("trouvée ou null", async () => {
    const { db, org } = await seed();
    expect((await organizationByGuildId(db, "g1"))!.id).toBe(org.id);
    expect(await organizationByGuildId(db, "nope")).toBeNull();
  });
});
