import { randomBytes } from "node:crypto";
import { describe, expect, test } from "vitest";
import { createTestDb } from "@splat-league/db/test";
import type { Db } from "../client";
import { decryptToken } from "../crypto";
import { leagues, nintendoLinks, organizations, rosterEntries, seasonTeams, seasons, teams, users } from "../schema";
import { checkImportRequirement, linkNintendo, seasonTeamLinks, unlinkNintendo } from "./nintendo";

const KEY = randomBytes(32);

async function seed(db: Db, opts: { importRequired?: boolean; status?: "registration" | "running" } = {}) {
  const [org] = await db
    .insert(organizations)
    .values({ discordGuildId: "g", name: "g", importRequired: opts.importRequired ?? false })
    .returning();
  const organizationId = org!.id;
  const [league] = await db.insert(leagues).values({ organizationId, name: "L" }).returning();
  const [season] = await db
    .insert(seasons)
    .values({ organizationId, leagueId: league!.id, name: "S", firstMonday: "2027-01-04", status: opts.status ?? "running" })
    .returning();
  const [team] = await db.insert(teams).values({ organizationId, name: "Alpha" }).returning();
  const [st] = await db.insert(seasonTeams).values({ organizationId, seasonId: season!.id, teamId: team!.id }).returning();
  const ids: string[] = [];
  for (const n of ["p1", "p2"]) {
    const [u] = await db.insert(users).values({ discordId: n, discordUsername: n }).returning();
    await db.insert(rosterEntries).values({ organizationId, seasonId: season!.id, seasonTeamId: st!.id, userId: u!.id });
    ids.push(u!.id);
  }
  return { seasonTeamId: st!.id, p1: ids[0]!, p2: ids[1]! };
}

describe("liaison Nintendo", () => {
  test("jeton chiffré au repos ; le capitaine voit qui est lié", async () => {
    const db = await createTestDb();
    const { seasonTeamId, p1, p2 } = await seed(db);
    await linkNintendo(db, KEY, p1, "secret-token");

    const [row] = await db.select().from(nintendoLinks);
    expect(row!.sessionToken).not.toContain("secret-token");
    expect(decryptToken(KEY, row!.sessionToken)).toBe("secret-token");
    expect(await seasonTeamLinks(db, seasonTeamId)).toEqual(
      expect.arrayContaining([{ userId: p1, linked: true }, { userId: p2, linked: false }]),
    );
  });

  test("re-liaison : le jeton est remplacé", async () => {
    const db = await createTestDb();
    const { p1 } = await seed(db);
    await linkNintendo(db, KEY, p1, "t1");
    await linkNintendo(db, KEY, p1, "t2");
    const rows = await db.select().from(nintendoLinks);
    expect(rows.map((r) => decryptToken(KEY, r.sessionToken))).toEqual(["t2"]);
  });

  test("déliage : suppression immédiate ; signale l'équipe en saison qui n'a plus aucun joueur lié", async () => {
    const db = await createTestDb();
    const { seasonTeamId, p1, p2 } = await seed(db);
    await linkNintendo(db, KEY, p1, "t1");
    await linkNintendo(db, KEY, p2, "t2");

    expect(await unlinkNintendo(db, p1)).toEqual({ teamsWithoutLink: [] });
    expect(await unlinkNintendo(db, p2)).toEqual({ teamsWithoutLink: [seasonTeamId] });
    expect(await db.select().from(nintendoLinks)).toEqual([]);
  });
});

describe("checkImportRequirement", () => {
  test("import obligatoire : inscription refusée sans joueur lié, avec la raison", async () => {
    const db = await createTestDb();
    const { seasonTeamId, p1 } = await seed(db, { importRequired: true, status: "registration" });
    expect(await checkImportRequirement(db, seasonTeamId)).toEqual({ ok: false, error: "NO_LINKED_PLAYER" });
    await linkNintendo(db, KEY, p1, "t");
    expect(await checkImportRequirement(db, seasonTeamId)).toEqual({ ok: true, value: undefined });
  });

  test("option désactivée : inscription libre", async () => {
    const db = await createTestDb();
    const { seasonTeamId } = await seed(db, { status: "registration" });
    expect(await checkImportRequirement(db, seasonTeamId)).toEqual({ ok: true, value: undefined });
  });
});
