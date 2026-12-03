import type { ModeId, Side } from "@splat-league/core";
import { describe, expect, test } from "vitest";
import { createTestDb } from "@splat-league/db/test";
import type { Db } from "../client";
import {
  divisions, gamePlayers, games, leagues, matches, organizations, pickbanActions, rosterEntries, seasonTeams, seasons,
  teams, users, weeks,
} from "../schema";
import { divisionStats, playerStats, teamStats } from "./stats";

type Kind = "regular" | "tiebreak" | "playoff";
/** Manche : [numéro, mode, carte, vainqueur]. */
type G = [number, ModeId, string, Side];

/** Organisation avec ligue ; helpers pour créer saisons, divisions, équipes et matchs joués. */
async function seedOrg(db: Db, guild = "g1") {
  const [org] = await db.insert(organizations).values({ discordGuildId: guild, name: guild }).returning();
  const organizationId = org!.id;
  const [league] = await db.insert(leagues).values({ organizationId, name: "L" }).returning();
  const teamIds: Record<string, string> = {};

  const team = async (name: string) => {
    if (!teamIds[name]) {
      const [t] = await db.insert(teams).values({ organizationId, name }).returning();
      teamIds[name] = t!.id;
    }
    return teamIds[name]!;
  };

  const division = async (seasonName = "S1") => {
    const [season] = await db
      .insert(seasons)
      .values({ organizationId, leagueId: league!.id, name: seasonName, firstMonday: "2027-01-04" })
      .returning();
    const [div] = await db.insert(divisions).values({ organizationId, seasonId: season!.id, rank: 1, name: "D1" }).returning();
    const [week] = await db
      .insert(weeks)
      .values({
        organizationId, divisionId: div!.id, index: 1,
        startsAt: new Date("2027-01-04T00:00:00Z"), endsAt: new Date("2027-01-10T23:59:59Z"),
      })
      .returning();
    const st: Record<string, string> = {};
    const seasonTeam = async (name: string) => {
      if (!st[name]) {
        const [row] = await db
          .insert(seasonTeams)
          .values({ organizationId, seasonId: season!.id, teamId: await team(name), divisionId: div!.id })
          .returning();
        st[name] = row!.id;
      }
      return st[name]!;
    };

    /** Match a vs b validé avec ses manches (ou forfait de `forfeit`). */
    const match = async (
      a: string, b: string, gs: G[],
      opts: { kind?: Kind; forfeit?: Side; at?: string } = {},
    ) => {
      const kind = opts.kind ?? "regular";
      const playoff = kind === "playoff";
      const [m] = await db
        .insert(matches)
        .values({
          organizationId, divisionId: div!.id, weekId: week!.id, originalWeekId: week!.id,
          teamAId: await seasonTeam(a), teamBId: await seasonTeam(b), kind,
          status: opts.forfeit ? "forfeit" : "validated", forfeitLoser: opts.forfeit,
          scheduledAt: new Date(opts.at ?? "2027-01-06T20:00:00Z"),
          playoffRound: playoff ? 1 : null, playoffPosition: playoff ? Math.floor(Math.random() * 1e6) : null,
        })
        .returning();
      if (gs.length) {
        await db.insert(games).values(
          gs.map(([number, mode, stage, winner]) => ({ organizationId, matchId: m!.id, number, mode, stage, winner })),
        );
      }
      return m!.id;
    };

    /** Actions de pick/ban : [manche, type, côté, carte (null = pas de ban), délai expiré]. */
    const pickban = (matchId: string, actions: [number, "pick" | "ban", Side, string | null, boolean?][]) =>
      db.insert(pickbanActions).values(
        actions.map(([gameNumber, kind, side, stage, timedOut]) => ({
          organizationId, matchId, gameNumber, kind, side, stage, timedOut: timedOut ?? false,
        })),
      );

    return { seasonId: season!.id, divisionId: div!.id, seasonTeam, match, pickban };
  };

  return { organizationId, team, division };
}

describe("teamStats", () => {
  test("taux de victoire par mode et par carte, manche 0 incluse, forfait exclu", async () => {
    const db = await createTestDb();
    const { organizationId, team, division } = await seedOrg(db);
    const d = await division();
    await d.match("Alpha", "Beta", [
      [0, "TW", "makomart", "A"],
      [1, "SZ", "wahoo-world", "A"],
      [2, "SZ", "makomart", "B"],
      [3, "RM", "wahoo-world", "A"],
    ]);
    await d.match("Gamma", "Alpha", [[1, "SZ", "wahoo-world", "B"]]);
    await d.match("Alpha", "Gamma", [], { forfeit: "B" });

    const s = await teamStats(db, { organizationId, teamId: await team("Alpha") });

    expect(s.overall).toEqual({ played: 5, won: 4 });
    expect(s.byMode).toEqual([
      { mode: "SZ", played: 3, won: 2 },
      { mode: "RM", played: 1, won: 1 },
      { mode: "TW", played: 1, won: 1 },
    ]);
    expect(s.byStage).toEqual([
      { stage: "wahoo-world", played: 3, won: 3 },
      { stage: "makomart", played: 2, won: 1 },
    ]);
  });

  test("cartes choisies et bannies : ban expiré et pick aléatoire non comptés", async () => {
    const db = await createTestDb();
    const { organizationId, team, division } = await seedOrg(db);
    const d = await division();
    const m1 = await d.match("Alpha", "Beta", [
      [0, "TW", "makomart", "B"],
      [1, "SZ", "wahoo-world", "A"],
      [2, "RM", "umami-ruins", "B"],
      [3, "SZ", "makomart", "A"],
    ]);
    await d.pickban(m1, [
      [1, "ban", "B", "makomart"],
      [1, "pick", "A", "wahoo-world"],
      [2, "ban", "A", null, true],
      [2, "pick", "B", "umami-ruins"],
      [3, "ban", "B", "wahoo-world"],
      [3, "pick", "A", "makomart", true],
    ]);
    const m2 = await d.match("Gamma", "Alpha", [[1, "SZ", "wahoo-world", "A"]]);
    await d.pickban(m2, [
      [1, "ban", "A", "umami-ruins"],
      [1, "pick", "B", "wahoo-world"],
    ]);

    const alpha = await teamStats(db, { organizationId, teamId: await team("Alpha") });
    expect(alpha.picks).toEqual([{ stage: "wahoo-world", count: 2 }]);
    expect(alpha.bans).toEqual([]);

    const beta = await teamStats(db, { organizationId, teamId: await team("Beta") });
    expect(beta.picks).toEqual([{ stage: "umami-ruins", count: 1 }]);
    expect(beta.bans).toEqual([
      { stage: "makomart", count: 1 },
      { stage: "wahoo-world", count: 1 },
    ]);

    const gamma = await teamStats(db, { organizationId, teamId: await team("Gamma") });
    expect(gamma.picks).toEqual([]);
    expect(gamma.bans).toEqual([{ stage: "umami-ruins", count: 1 }]);
    expect(alpha.byStage.find((x) => x.stage === "makomart")).toEqual({ stage: "makomart", played: 2, won: 1 });
  });

  test("filtres saison et phase, cumul toutes saisons, isolation par organisation", async () => {
    const db = await createTestDb();
    const { organizationId, team, division } = await seedOrg(db);
    const s1 = await division("S1");
    await s1.match("Alpha", "Beta", [[1, "SZ", "makomart", "A"]]);
    await s1.match("Alpha", "Beta", [[1, "TC", "makomart", "B"]], { kind: "tiebreak" });
    await s1.match("Beta", "Alpha", [[1, "RM", "makomart", "B"]], { kind: "playoff" });
    const s2 = await division("S2");
    await s2.match("Alpha", "Beta", [[1, "CB", "makomart", "A"]]);
    const other = await seedOrg(db, "g2");
    await (await other.division()).match("Alpha", "Beta", [[1, "SZ", "makomart", "B"]]);

    const teamId = await team("Alpha");
    const modes = async (scope: { seasonId?: string; phase?: "regular" | "playoff" }) =>
      (await teamStats(db, { organizationId, teamId, ...scope })).byMode.map((m) => `${m.mode}:${m.won}/${m.played}`).sort();

    expect(await modes({})).toEqual(["CB:1/1", "RM:1/1", "SZ:1/1", "TC:0/1"]);
    expect(await modes({ seasonId: s1.seasonId })).toEqual(["RM:1/1", "SZ:1/1", "TC:0/1"]);
    expect(await modes({ seasonId: s1.seasonId, phase: "regular" })).toEqual(["SZ:1/1", "TC:0/1"]);
    expect(await modes({ phase: "playoff" })).toEqual(["RM:1/1"]);
    expect(await modes({ seasonId: s2.seasonId })).toEqual(["CB:1/1"]);
    expect((await teamStats(db, { organizationId: other.organizationId, teamId })).overall).toEqual({ played: 0, won: 0 });
  });
});

describe("divisionStats", () => {
  test("cartes jouées, choisies et bannies d'une division ou d'une saison", async () => {
    const db = await createTestDb();
    const { organizationId, division } = await seedOrg(db);
    const d1 = await division("S1");
    const m = await d1.match("Alpha", "Beta", [
      [0, "TW", "makomart", "A"],
      [1, "SZ", "wahoo-world", "B"],
      [2, "RM", "umami-ruins", "A"],
    ]);
    await d1.pickban(m, [
      [1, "ban", "A", "makomart"],
      [1, "pick", "B", "wahoo-world"],
      [2, "ban", "B", null, true],
      [2, "pick", "A", "umami-ruins", true],
    ]);
    await d1.match("Gamma", "Beta", [[1, "SZ", "wahoo-world", "A"]], { forfeit: "B" });
    const d2 = await division("S2");
    await d2.match("Alpha", "Beta", [[1, "SZ", "makomart", "A"]]);

    expect((await divisionStats(db, { organizationId, divisionId: d1.divisionId })).stages).toEqual([
      { stage: "makomart", played: 1, picked: 0, banned: 1 },
      { stage: "umami-ruins", played: 1, picked: 0, banned: 0 },
      { stage: "wahoo-world", played: 1, picked: 1, banned: 0 },
    ]);
    expect((await divisionStats(db, { organizationId, seasonId: d2.seasonId })).stages).toEqual([
      { stage: "makomart", played: 1, picked: 0, banned: 0 },
    ]);
    const other = await seedOrg(db, "g2");
    expect((await divisionStats(db, { organizationId: other.organizationId, seasonId: d2.seasonId })).stages).toEqual([]);
  });
});

describe("playerStats", () => {
  test("calculées sur les manches à composition connue, avec la base de calcul", async () => {
    const db = await createTestDb();
    const { organizationId, division } = await seedOrg(db);
    const [ana, bob] = await db
      .insert(users)
      .values([{ discordId: "ana", discordUsername: "ana" }, { discordId: "bob", discordUsername: "bob" }])
      .returning();
    const d = await division();
    const alpha = await d.seasonTeam("Alpha");
    const beta = await d.seasonTeam("Beta");
    // Ana chez Alpha jusqu'au 15/01, puis transférée chez Beta.
    await db.insert(rosterEntries).values([
      { organizationId, seasonId: d.seasonId, seasonTeamId: alpha, userId: ana!.id, joinedAt: new Date("2027-01-01T00:00:00Z"), leftAt: new Date("2027-01-15T00:00:00Z") },
      { organizationId, seasonId: d.seasonId, seasonTeamId: beta, userId: ana!.id, joinedAt: new Date("2027-01-15T00:00:00Z") },
      { organizationId, seasonId: d.seasonId, seasonTeamId: alpha, userId: bob!.id, joinedAt: new Date("2027-01-01T00:00:00Z") },
    ]);
    const compo = (matchId: string, gameNumber: number, side: Side, userId: string) =>
      db.insert(gamePlayers).values({ organizationId, matchId, gameNumber, side, userId });

    // Match importé (composition connue) : Ana joue les manches 0 et 1, Bob la 2.
    const m1 = await d.match("Alpha", "Beta", [
      [0, "TW", "makomart", "A"],
      [1, "SZ", "wahoo-world", "B"],
      [2, "SZ", "makomart", "A"],
    ], { at: "2027-01-06T20:00:00Z" });
    await compo(m1, 0, "A", ana!.id);
    await compo(m1, 1, "A", ana!.id);
    await compo(m1, 2, "A", bob!.id);
    // Match non importé d'Alpha : 2 manches sans composition.
    await d.match("Gamma", "Alpha", [[1, "SZ", "makomart", "B"], [2, "RM", "makomart", "B"]], { at: "2027-01-08T20:00:00Z" });
    // Après transfert, chez Beta (côté B), importé.
    const m3 = await d.match("Gamma", "Beta", [[1, "RM", "umami-ruins", "B"]], { at: "2027-01-20T20:00:00Z" });
    await compo(m3, 1, "B", ana!.id);
    // Match d'Alpha après le départ d'Ana : hors base.
    await d.match("Alpha", "Gamma", [[1, "SZ", "makomart", "A"]], { at: "2027-01-22T20:00:00Z" });
    // Forfait : exclu.
    await d.match("Beta", "Delta", [], { forfeit: "B", at: "2027-01-23T20:00:00Z" });

    const s = await playerStats(db, { organizationId, userId: ana!.id });
    expect(s.base).toEqual({ knownGames: 4, teamGames: 6 });
    expect(s.overall).toEqual({ played: 3, won: 2 });
    expect(s.byMode).toEqual([
      { mode: "RM", played: 1, won: 1 },
      { mode: "SZ", played: 1, won: 0 },
      { mode: "TW", played: 1, won: 1 },
    ]);
    expect(s.byStage).toEqual([
      { stage: "makomart", played: 1, won: 1 },
      { stage: "umami-ruins", played: 1, won: 1 },
      { stage: "wahoo-world", played: 1, won: 0 },
    ]);
  });

  test("aucun match importé : base à zéro connue, stats vides", async () => {
    const db = await createTestDb();
    const { organizationId, division } = await seedOrg(db);
    const [ana] = await db.insert(users).values({ discordId: "ana", discordUsername: "ana" }).returning();
    const d = await division();
    await db.insert(rosterEntries).values({
      organizationId, seasonId: d.seasonId, seasonTeamId: await d.seasonTeam("Alpha"), userId: ana!.id,
      joinedAt: new Date("2027-01-01T00:00:00Z"),
    });
    await d.match("Alpha", "Beta", [[1, "SZ", "makomart", "A"]]);

    const s = await playerStats(db, { organizationId, userId: ana!.id });
    expect(s.base).toEqual({ knownGames: 0, teamGames: 1 });
    expect(s.overall).toEqual({ played: 0, won: 0 });
    expect(s.byMode).toEqual([]);
  });
});
