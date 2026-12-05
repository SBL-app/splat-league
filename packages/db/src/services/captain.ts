import { and, eq, isNull } from "drizzle-orm";
import type { Db } from "../client";
import { rosterEntries } from "../schema";

export class NotCaptainError extends Error {
  constructor(userId: string, seasonTeamId: string) {
    super(`User ${userId} is not a captain of season team ${seasonTeamId}`);
    this.name = "NotCaptainError";
  }
}

async function isCaptain(db: Db, userId: string, seasonTeamId: string): Promise<boolean> {
  const rows = await db
    .select({ id: rosterEntries.id })
    .from(rosterEntries)
    .where(
      and(
        eq(rosterEntries.seasonTeamId, seasonTeamId),
        eq(rosterEntries.userId, userId),
        eq(rosterEntries.isCaptain, true),
        isNull(rosterEntries.leftAt),
      ),
    )
    .limit(1);
  return rows.length > 0;
}

/** Capitaine = entrée de roster active avec `is_captain`. Lève `NotCaptainError` sinon. */
export async function assertCaptain(db: Db, userId: string, seasonTeamId: string): Promise<void> {
  if (!(await isCaptain(db, userId, seasonTeamId))) throw new NotCaptainError(userId, seasonTeamId);
}

/** Côté du match dont l'utilisateur est capitaine ; null s'il ne l'est d'aucun. */
export async function captainSide(
  db: Db,
  userId: string,
  match: { teamAId: string; teamBId: string },
): Promise<"A" | "B" | null> {
  if (await isCaptain(db, userId, match.teamAId)) return "A";
  if (await isCaptain(db, userId, match.teamBId)) return "B";
  return null;
}
