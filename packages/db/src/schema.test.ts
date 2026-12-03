import { and, eq } from "drizzle-orm";
import { describe, expect, test } from "vitest";
import { createTestDb } from "@splat-league/db/test";
import {
  divisions, leagues, matches, organizations, weeks, rosterEntries, seasonTeams, seasons, teams, users,
} from "./schema";

async function seed() {
  const db = await createTestDb();
  const [org] = await db.insert(organizations).values({ discordGuildId: "g1", name: "Org" }).returning();
  const [league] = await db.insert(leagues).values({ organizationId: org!.id, name: "L" }).returning();
  const [season] = await db
    .insert(seasons)
    .values({ organizationId: org!.id, leagueId: league!.id, name: "S1", firstMonday: "2026-01-05" })
    .returning();
  const [div] = await db
    .insert(divisions)
    .values({ organizationId: org!.id, seasonId: season!.id, rank: 1, name: "D1" })
    .returning();
  const mkTeam = async (name: string) => {
    const [t] = await db.insert(teams).values({ organizationId: org!.id, name }).returning();
    const [st] = await db
      .insert(seasonTeams)
      .values({ organizationId: org!.id, seasonId: season!.id, teamId: t!.id, divisionId: div!.id })
      .returning();
    return st!;
  };
  const [user] = await db.insert(users).values({ discordId: "u1", discordUsername: "u" }).returning();
  return { db, org: org!, season: season!, div: div!, user: user!, mkTeam };
}

describe("schéma", () => {
  test("migrations appliquées et chaîne org→league→season→division→season_team insérable", async () => {
    const { org, mkTeam } = await seed();
    const st = await mkTeam("A");
    expect(st.organizationId).toBe(org.id);
    expect(org.timezone).toBe("Europe/Paris");
    expect(org.pickbanTimeoutSec).toBe(120);
  });

  test("un joueur actif dans deux équipes de la même saison → violation d'unicité", async () => {
    const { db, org, season, user, mkTeam } = await seed();
    const [a, b] = [await mkTeam("A"), await mkTeam("B")];
    const row = (st: typeof a) => ({
      organizationId: org.id, seasonId: season.id, seasonTeamId: st.id, userId: user.id,
    });
    await db.insert(rosterEntries).values(row(a));
    await expect(db.insert(rosterEntries).values(row(b))).rejects.toSatisfy(
      (e: any) => e.cause?.code === "23505" && e.cause?.constraint === "roster_entries_active_player",
    );
  });

  test("après left_at renseigné, le joueur peut rejoindre une autre équipe de la saison", async () => {
    const { db, org, season, user, mkTeam } = await seed();
    const [a, b] = [await mkTeam("A"), await mkTeam("B")];
    const row = (st: typeof a) => ({
      organizationId: org.id, seasonId: season.id, seasonTeamId: st.id, userId: user.id,
    });
    await db.insert(rosterEntries).values({ ...row(a), leftAt: new Date() });
    await db.insert(rosterEntries).values(row(b));
    const rows = await db
      .select()
      .from(rosterEntries)
      .where(and(eq(rosterEntries.seasonId, season.id), eq(rosterEntries.userId, user.id)));
    expect(rows).toHaveLength(2);
    expect(rows.filter((r) => r.leftAt !== null)).toHaveLength(1);
    expect(rows.filter((r) => r.leftAt === null)).toHaveLength(1);
  });

  test("match avec team_a = team_b → violation de check", async () => {
    const { db, org, div, mkTeam } = await seed();
    const a = await mkTeam("A");
    const [w] = await db
      .insert(weeks)
      .values({ organizationId: org.id, divisionId: div.id, index: 1, startsAt: new Date(), endsAt: new Date() })
      .returning();
    await expect(
      db.insert(matches).values({
        organizationId: org.id, divisionId: div.id, weekId: w!.id, originalWeekId: w!.id,
        teamAId: a.id, teamBId: a.id,
      }),
    ).rejects.toSatisfy((e: any) => e.cause?.code === "23514" && e.cause?.constraint === "matches_distinct_teams");
  });

  test("forfeit_loser cohérent avec status=forfeit → violation de check sinon", async () => {
    const { db, org, div, mkTeam } = await seed();
    const [a, b] = [await mkTeam("A"), await mkTeam("B")];
    const [w] = await db
      .insert(weeks)
      .values({ organizationId: org.id, divisionId: div.id, index: 1, startsAt: new Date(), endsAt: new Date() })
      .returning();
    const base = { organizationId: org.id, divisionId: div.id, weekId: w!.id, originalWeekId: w!.id, teamAId: a.id, teamBId: b.id };
    const violates = (e: any) => e.cause?.code === "23514" && e.cause?.constraint === "matches_forfeit_consistency";
    await expect(db.insert(matches).values({ ...base, status: "forfeit" })).rejects.toSatisfy(violates);
    await expect(db.insert(matches).values({ ...base, forfeitLoser: "A" })).rejects.toSatisfy(violates);
    await db.insert(matches).values({ ...base, status: "forfeit", forfeitLoser: "A" });
  });

  test("suppression d'une division → season_teams.division_id passe à NULL", async () => {
    const { db, div, mkTeam } = await seed();
    const st = await mkTeam("A");
    await db.delete(divisions).where(eq(divisions.id, div.id));
    const [row] = await db.select().from(seasonTeams).where(eq(seasonTeams.id, st.id));
    expect(row!.divisionId).toBeNull();
  });
});
