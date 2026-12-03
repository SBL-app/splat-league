import type { Result } from "@splat-league/core";
import { and, eq, inArray, isNull, sql } from "drizzle-orm";
import type { Db } from "../client";
import { encryptToken } from "../crypto";
import { nintendoLinks, organizations, rosterEntries, seasonTeams, seasons } from "../schema";

/** Liaison Nintendo (consentement recueilli par l'appelant) : le `session_token` est chiffré avant stockage. */
export async function linkNintendo(db: Db, key: Buffer, userId: string, sessionToken: string): Promise<void> {
  const sealed = encryptToken(key, sessionToken);
  await db
    .insert(nintendoLinks)
    .values({ userId, sessionToken: sealed })
    .onConflictDoUpdate({ target: nintendoLinks.userId, set: { sessionToken: sealed } });
}

/**
 * Déliage : suppression immédiate du jeton. Renvoie les équipes de saisons en cours du joueur
 * qui n'ont plus aucun joueur lié (alerte capitaine + staff, sans blocage).
 */
export async function unlinkNintendo(db: Db, userId: string): Promise<{ teamsWithoutLink: string[] }> {
  await db.delete(nintendoLinks).where(eq(nintendoLinks.userId, userId));
  const mine = await db
    .select({ id: rosterEntries.seasonTeamId })
    .from(rosterEntries)
    .innerJoin(seasons, eq(seasons.id, rosterEntries.seasonId))
    .where(and(eq(rosterEntries.userId, userId), isNull(rosterEntries.leftAt), eq(seasons.status, "running")));
  return { teamsWithoutLink: await teamsWithoutLink(db, mine.map((r) => r.id)) };
}

/** Parmi ces équipes de saison, celles dont aucun joueur actif du roster n'est lié (à appeler aussi après un départ). */
export async function teamsWithoutLink(db: Db, seasonTeamIds: readonly string[]): Promise<string[]> {
  if (!seasonTeamIds.length) return [];
  const rows = await db
    .select({ id: rosterEntries.seasonTeamId, linked: sql<number>`count(${nintendoLinks.userId})`.mapWith(Number) })
    .from(rosterEntries)
    .leftJoin(nintendoLinks, eq(nintendoLinks.userId, rosterEntries.userId))
    .where(and(inArray(rosterEntries.seasonTeamId, [...seasonTeamIds]), isNull(rosterEntries.leftAt)))
    .groupBy(rosterEntries.seasonTeamId);
  return rows.filter((r) => r.linked === 0).map((r) => r.id);
}

/** Roster actif d'une équipe de saison, avec l'état de liaison de chaque joueur. */
export async function seasonTeamLinks(db: Db, seasonTeamId: string): Promise<{ userId: string; linked: boolean }[]> {
  const rows = await db
    .select({ userId: rosterEntries.userId, link: nintendoLinks.userId })
    .from(rosterEntries)
    .leftJoin(nintendoLinks, eq(nintendoLinks.userId, rosterEntries.userId))
    .where(and(eq(rosterEntries.seasonTeamId, seasonTeamId), isNull(rosterEntries.leftAt)));
  return rows.map((r) => ({ userId: r.userId, linked: r.link !== null }));
}

/** Import obligatoire : l'inscription d'une équipe à la saison exige au moins un joueur lié. */
export async function checkImportRequirement(db: Db, seasonTeamId: string): Promise<Result<void, "NO_LINKED_PLAYER">> {
  const [row] = await db
    .select({ required: organizations.importRequired })
    .from(seasonTeams)
    .innerJoin(organizations, eq(organizations.id, seasonTeams.organizationId))
    .where(eq(seasonTeams.id, seasonTeamId));
  if (!row?.required || (await teamsWithoutLink(db, [seasonTeamId])).length === 0) return { ok: true, value: undefined };
  return { ok: false, error: "NO_LINKED_PLAYER" };
}
