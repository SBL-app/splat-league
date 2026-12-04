import { eq } from "drizzle-orm";
import type { Db } from "../client";
import { organizations } from "../schema";

/** L'organisation est identifiée par l'id du serveur Discord (SPEC.md §2). */
export async function organizationByGuildId(db: Db, guildId: string) {
  const [org] = await db.select().from(organizations).where(eq(organizations.discordGuildId, guildId)).limit(1);
  return org ?? null;
}
