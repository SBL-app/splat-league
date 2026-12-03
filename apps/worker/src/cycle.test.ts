import { randomBytes } from "node:crypto";
import type { ImportedBattle, ImportedPlayer, Side } from "@splat-league/core";
import {
  type Db, disputes, divisions, encryptToken, gamePlayers, games, importedBattles, inGameNames, leagues, matches,
  nintendoLinks, organizations, rosterEntries, seasonTeams, seasons, selectBattlesByStaff, teams, users, weekGames, weeks,
} from "@splat-league/db";
import { createTestDb } from "@splat-league/db/test";
import { asc, eq } from "drizzle-orm";
import { describe, expect, test } from "vitest";
import { runImportCycle } from "./cycle";
import type { FetchedBattle, SplatNetClient } from "./splatnet";

const KEY = randomBytes(32);
const T = new Date("2027-01-06T20:00:00Z");
const min = (m: number) => new Date(T.getTime() + m * 60_000);
const STAGES = ["s1", "s2", "s3", "s4", "s5", "s6", "s7"];

/** Match Alpha (A) vs Beta (B) prévu à T, manches 1..7 en zones sur s1..s7 ; a1 et b1 liés. */
async function seed(db: Db) {
  const [org] = await db.insert(organizations).values({ discordGuildId: "g", name: "g" }).returning();
  const organizationId = org!.id;
  const [league] = await db.insert(leagues).values({ organizationId, name: "L" }).returning();
  const [season] = await db
    .insert(seasons)
    .values({ organizationId, leagueId: league!.id, name: "S1", firstMonday: "2027-01-04", status: "running" })
    .returning();
  const [div] = await db.insert(divisions).values({ organizationId, seasonId: season!.id, rank: 1, name: "D1" }).returning();
  const [week] = await db
    .insert(weeks)
    .values({ organizationId, divisionId: div!.id, index: 1, startsAt: min(-3000), endsAt: min(3000) })
    .returning();
  await db.insert(weekGames).values(STAGES.map((stage, i) => ({ organizationId, weekId: week!.id, number: i + 1, mode: "SZ" as const, stage })));

  const userIds: Record<string, string> = {};
  const team = async (name: string, prefix: string) => {
    const [t] = await db.insert(teams).values({ organizationId, name }).returning();
    const [st] = await db
      .insert(seasonTeams)
      .values({ organizationId, seasonId: season!.id, teamId: t!.id, divisionId: div!.id })
      .returning();
    for (let i = 1; i <= 4; i++) {
      const [u] = await db.insert(users).values({ discordId: `${prefix}${i}`, discordUsername: `${prefix}${i}` }).returning();
      userIds[`${prefix}${i}`] = u!.id;
      await db.insert(inGameNames).values({ userId: u!.id, name: `${prefix}${i}#0`, validFrom: min(-10_000) });
      await db.insert(rosterEntries).values({
        organizationId, seasonId: season!.id, seasonTeamId: st!.id, userId: u!.id, joinedAt: min(-10_000),
      });
    }
    return st!.id;
  };
  const teamAId = await team("Alpha", "a");
  const teamBId = await team("Beta", "b");
  for (const u of ["a1", "b1"]) {
    await db.insert(nintendoLinks).values({ userId: userIds[u]!, sessionToken: encryptToken(KEY, `token-${u}`) });
  }
  const [match] = await db
    .insert(matches)
    .values({
      organizationId, divisionId: div!.id, weekId: week!.id, originalWeekId: week!.id, teamAId, teamBId,
      status: "scheduled", scheduledAt: T,
    })
    .returning();
  return { organizationId, matchId: match!.id, userIds };
}

const seen = (...ids: string[]): ImportedPlayer[] => ids.map((id) => ({ nplnId: `n-${id}`, name: `${id}#0` }));
const A4 = seen("a1", "a2", "a3", "a4");
const B4 = seen("b1", "b2", "b3", "b4");
/** Partie jouée à T + `m` minutes ; le vainqueur est donné par côté. */
const battle = (m: number, stage: string, winner: Side, a = A4): FetchedBattle => {
  const b: ImportedBattle = { id: `bt-${m}`, playedAt: min(m), mode: "SZ", stage, teams: [a, B4], winner: winner === "A" ? 0 : 1 };
  return { battle: b, raw: { id: b.id } };
};

/** Client factice : renvoie l'historique courant, quel que soit le joueur lié ; trace les jetons utilisés. */
function fakeClient(history: FetchedBattle[]) {
  const tokens: string[] = [];
  const client: SplatNetClient = {
    async fetchPrivateBattles(sessionToken) {
      tokens.push(sessionToken);
      return history;
    },
  };
  return { client, tokens, history };
}

const status = async (db: Db, id: string) =>
  (await db.select({ s: matches.status }).from(matches).where(eq(matches.id, id)))[0]!.s;

describe("runImportCycle", () => {
  test("fenêtre : rien avant l'heure prévue ni après +2 h 30 (secours manuel v1)", async () => {
    const db = await createTestDb();
    const { matchId } = await seed(db);
    const fake = fakeClient([battle(5, "s1", "A")]);

    await runImportCycle(db, { client: fake.client, key: KEY, now: min(-1) });
    await runImportCycle(db, { client: fake.client, key: KEY, now: min(151) });

    expect(fake.tokens).toEqual([]);
    expect(await status(db, matchId)).toBe("scheduled");
  });

  test("import partiel puis complet : arrêt à 4 manches, compositions, id npln, purge des non associées", async () => {
    const db = await createTestDb();
    const { matchId, userIds } = await seed(db);
    const fake = fakeClient([battle(5, "s1", "A"), battle(12, "s9", "B"), battle(20, "s2", "B")]);

    const first = await runImportCycle(db, { client: fake.client, key: KEY, now: min(25) });
    expect(first).toEqual([{ matchId, outcome: "PENDING" }]);
    expect(fake.tokens).toHaveLength(1);
    expect(fake.tokens[0]).toMatch(/^token-(a1|b1)$/);
    expect(await status(db, matchId)).toBe("in_progress");

    fake.history.push(battle(30, "s3", "A"), battle(40, "s4", "A"), battle(50, "s5", "A"), battle(60, "s6", "A"));
    const second = await runImportCycle(db, { client: fake.client, key: KEY, now: min(65) });
    expect(second).toEqual([{ matchId, outcome: "VALIDATE" }]);
    expect(await status(db, matchId)).toBe("validated");

    const g = await db.select().from(games).where(eq(games.matchId, matchId)).orderBy(asc(games.number));
    expect(g.map((x) => [x.number, x.stage, x.winner])).toEqual([
      [1, "s1", "A"], [2, "s2", "B"], [3, "s3", "A"], [4, "s4", "A"], [5, "s5", "A"],
    ]);
    const comp = await db.select().from(gamePlayers).where(eq(gamePlayers.matchId, matchId));
    expect(comp).toHaveLength(5 * 8);

    const [a2] = await db.select({ npln: users.nplnId }).from(users).where(eq(users.id, userIds.a2!));
    expect(a2!.npln).toBe("n-a2");

    const kept = await db.select().from(importedBattles).where(eq(importedBattles.matchId, matchId));
    expect(kept.map((b) => b.battleId).sort()).toEqual(["bt-20", "bt-30", "bt-40", "bt-5", "bt-50"]);
    expect(kept.every((b) => b.gameNumber !== null)).toBe(true);

    // Match validé : plus interrogé.
    await runImportCycle(db, { client: fake.client, key: KEY, now: min(70) });
    expect(fake.tokens).toHaveLength(2);
  });

  test("score saisi à la main divergent : l'import fait foi, avec notification", async () => {
    const db = await createTestDb();
    const { organizationId, matchId } = await seed(db);
    await db.update(matches).set({ status: "awaiting_validation" }).where(eq(matches.id, matchId));
    await db.insert(games).values(
      [1, 2, 3, 4].map((number) => ({ organizationId, matchId, number, mode: "SZ" as const, stage: `s${number}`, winner: "B" as const })),
    );
    const fake = fakeClient(STAGES.slice(0, 4).map((s, i) => battle(i * 10, s, "A")));

    expect(await runImportCycle(db, { client: fake.client, key: KEY, now: min(45) })).toEqual([
      { matchId, outcome: "VALIDATE_DIVERGENT" },
    ]);
    const g = await db.select().from(games).where(eq(games.matchId, matchId));
    expect(g.every((x) => x.winner === "A")).toBe(true);
  });

  test("joueur non inscrit → litige staff avec la manche et le joueur", async () => {
    const db = await createTestDb();
    const { matchId } = await seed(db);
    const withRinger = [...seen("a1", "a2", "a3"), { nplnId: "n-zz", name: "Ringer#9" }];
    const fake = fakeClient([battle(0, "s1", "A"), battle(10, "s2", "A", withRinger), battle(20, "s3", "A"), battle(30, "s4", "A")]);

    expect(await runImportCycle(db, { client: fake.client, key: KEY, now: min(45) })).toEqual([
      { matchId, outcome: "DISPUTE_UNREGISTERED" },
    ]);
    expect(await status(db, matchId)).toBe("disputed");
    const [d] = await db.select().from(disputes).where(eq(disputes.matchId, matchId));
    expect(d).toMatchObject({ openedBy: null, status: "open" });
    expect(d!.details).toEqual({ unregistered: [{ gameNumber: 2, side: "A", player: { nplnId: "n-zz", name: "Ringer#9" } }] });
  });

  test("aucun joueur lié dans le match → pas d'import", async () => {
    const db = await createTestDb();
    const { matchId } = await seed(db);
    await db.delete(nintendoLinks);
    const fake = fakeClient([battle(5, "s1", "A")]);
    expect(await runImportCycle(db, { client: fake.client, key: KEY, now: min(10) })).toEqual([
      { matchId, outcome: "NO_LINKED_PLAYER" },
    ]);
    expect(fake.tokens).toEqual([]);
  });

  test("secours staff : manches sélectionnées dans l'historique importé, puis validation", async () => {
    const db = await createTestDb();
    const { matchId } = await seed(db);
    // Cartes non prévues : l'import n'associe rien.
    const fake = fakeClient([5, 15, 25, 35].map((m) => battle(m, "s9", "A")));
    expect(await runImportCycle(db, { client: fake.client, key: KEY, now: min(40) })).toEqual([{ matchId, outcome: "PENDING" }]);

    expect(await selectBattlesByStaff(db, matchId, ["bt-5", "bt-15", "bt-25", "bt-35"])).toBe("VALIDATE");
    const g = await db.select().from(games).where(eq(games.matchId, matchId)).orderBy(asc(games.number));
    expect(g.map((x) => [x.number, x.stage, x.winner])).toEqual([[1, "s9", "A"], [2, "s9", "A"], [3, "s9", "A"], [4, "s9", "A"]]);
    expect(await status(db, matchId)).toBe("validated");
  });

  /** Client factice par joueur lié : historique propre à chaque jeton. */
  function perTokenClient(histories: Record<string, FetchedBattle[]>): SplatNetClient {
    return { fetchPrivateBattles: async (token) => histories[token] ?? [] };
  }
  /** Même partie vue par un autre joueur : id SplatNet différent, même horodatage, mode et carte. */
  const seenBy = (who: string, f: FetchedBattle): FetchedBattle => ({ ...f, battle: { ...f.battle, id: `${who}-${f.battle.id}` } });

  test("sources différentes d'un cycle à l'autre : la progression est cumulée, doublons ignorés", async () => {
    const db = await createTestDb();
    const { matchId } = await seed(db);
    const all = STAGES.slice(0, 4).map((s, i) => battle(i * 10, s, "A"));
    const client = perTokenClient({
      "token-a1": all.slice(0, 2).map((f) => seenBy("a1", f)),
      "token-b1": all.slice(1, 4).map((f) => seenBy("b1", f)),
    });

    const first = await runImportCycle(db, { client, key: KEY, now: min(35) });
    const second = await runImportCycle(db, { client, key: KEY, now: min(40) });
    expect([first[0]!.outcome, second[0]!.outcome]).toEqual(["PENDING", "VALIDATE"]);
    expect(await db.select().from(games).where(eq(games.matchId, matchId))).toHaveLength(4);
    expect(await db.select().from(importedBattles).where(eq(importedBattles.matchId, matchId))).toHaveLength(4);
  });

  test("deux imports qui divergent sur une même partie → litige staff", async () => {
    const db = await createTestDb();
    const { matchId } = await seed(db);
    const all = STAGES.slice(0, 4).map((s, i) => battle(i * 10, s, "A"));
    const flipped = { ...all[0]!, battle: { ...all[0]!.battle, winner: 1 as const } };
    const client = perTokenClient({
      "token-a1": [seenBy("a1", all[0]!)],
      "token-b1": [seenBy("b1", flipped), ...all.slice(1).map((f) => seenBy("b1", f))],
    });

    await runImportCycle(db, { client, key: KEY, now: min(35) });
    await runImportCycle(db, { client, key: KEY, now: min(40) });
    expect(await status(db, matchId)).toBe("disputed");
    const [d] = await db.select().from(disputes).where(eq(disputes.matchId, matchId));
    expect(d!.reason).toBe("Imports divergents");
  });
});
