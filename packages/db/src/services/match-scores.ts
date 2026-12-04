import { computeScore, forfeitScore } from "@splat-league/core";
import { inArray } from "drizzle-orm";
import type { Db } from "../client";
import { games, type matches } from "../schema";

type Match = typeof matches.$inferSelect;

export const isConcluded = (m: Match) => m.status === "validated" || m.status === "forfeit";

/** Score des matchs terminés (validés ou forfait), par id de match. */
export async function scores(db: Db, ms: readonly Match[]) {
  const done = ms.filter(isConcluded);
  const gs = done.length ? await db.select().from(games).where(inArray(games.matchId, done.map((m) => m.id))) : [];
  return new Map(
    done.map((m) => {
      if (m.status === "forfeit") return [m.id, forfeitScore(m.forfeitLoser!)];
      const s = computeScore(gs.filter((g) => g.matchId === m.id));
      if (!s.ok) throw new Error(`Match ${m.id} validé avec un score invalide: ${s.error}`);
      return [m.id, s.value];
    }),
  );
}
