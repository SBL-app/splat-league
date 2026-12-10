import type { Result } from "@splat-league/core";
import { and, desc, eq, lte } from "drizzle-orm";
import type { Db } from "../client";
import { inGameNames, users } from "../schema";

export class InvalidInGameNameError extends Error {
  constructor(raw: string) {
    super(`Invalid in-game name "${raw}": expected "nom#1234"`);
    this.name = "InvalidInGameNameError";
  }
}

export class PlayerNotFoundError extends Error {
  constructor(userId: string) {
    super(`Player ${userId} not found`);
    this.name = "PlayerNotFoundError";
  }
}

const IN_GAME_NAME = /^[^#]{1,10}#\d{4}$/u;

/** Pseudo en jeu `nom#1234` : espaces de bord retirés, 1 à 10 caractères hors `#`, `#`, 4 chiffres. */
export function normalizeInGameName(raw: string): Result<string, "FORMAT"> {
  const name = raw.trim();
  return IN_GAME_NAME.test(name) ? { ok: true, value: name } : { ok: false, error: "FORMAT" };
}

/** Pseudo valable à la date `at` (défaut : maintenant) = ligne au `valid_from` le plus récent ≤ `at`. */
export async function currentInGameName(db: Db, userId: string, at: Date = new Date()): Promise<string | null> {
  const [row] = await db
    .select({ name: inGameNames.name })
    .from(inGameNames)
    .where(and(eq(inGameNames.userId, userId), lte(inGameNames.validFrom, at)))
    .orderBy(desc(inGameNames.validFrom), desc(inGameNames.createdAt))
    .limit(1);
  return row?.name ?? null;
}

/** Déclare (ou change) le pseudo en jeu ; identique au courant → aucune écriture. */
export async function declareInGameName(
  db: Db,
  input: { userId: string; name: string; now: Date },
): Promise<{ changed: boolean }> {
  const normalized = normalizeInGameName(input.name);
  if (!normalized.ok) throw new InvalidInGameNameError(input.name);
  const name = normalized.value;
  return db.transaction(async (tx) => {
    const [user] = await tx.select({ id: users.id }).from(users).where(eq(users.id, input.userId));
    if (!user) throw new PlayerNotFoundError(input.userId);
    if ((await currentInGameName(tx as unknown as Db, input.userId, input.now)) === name) return { changed: false };
    await tx.insert(inGameNames).values({ userId: input.userId, name, validFrom: input.now });
    return { changed: true };
  });
}

/** Historique du plus récent au plus ancien. */
export async function inGameNameHistory(db: Db, userId: string): Promise<{ name: string; validFrom: Date }[]> {
  return db
    .select({ name: inGameNames.name, validFrom: inGameNames.validFrom })
    .from(inGameNames)
    .where(eq(inGameNames.userId, userId))
    .orderBy(desc(inGameNames.validFrom), desc(inGameNames.createdAt));
}

export async function playerProfile(
  db: Db,
  userId: string,
): Promise<{ discordUsername: string; inGameName: string | null; history: { name: string; validFrom: Date }[] }> {
  const [user] = await db.select({ discordUsername: users.discordUsername }).from(users).where(eq(users.id, userId));
  if (!user) throw new PlayerNotFoundError(userId);
  const history = await inGameNameHistory(db, userId);
  return { discordUsername: user.discordUsername, inGameName: history[0]?.name ?? null, history };
}
