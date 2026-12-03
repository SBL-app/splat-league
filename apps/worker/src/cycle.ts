import { type Db, type ImportOutcome, applyImport, decryptToken, loadImportContext, matchesInImportWindow } from "@splat-league/db";
import type { SplatNetClient } from "./splatnet";

/** Période du worker : un cycle toutes les 5 minutes. */
export const CYCLE_MS = 5 * 60_000;

export type CycleResult = { matchId: string; outcome: ImportOutcome | "NO_LINKED_PLAYER" | "ERROR"; error?: unknown };

/**
 * Un cycle d'import : pour chaque match dans sa fenêtre, prend un joueur lié de l'une des deux équipes
 * (rotation d'un cycle à l'autre) et importe ses parties privées. Un match en échec n'arrête pas les autres.
 */
export async function runImportCycle(
  db: Db,
  deps: { client: SplatNetClient; key: Buffer; now: Date },
): Promise<CycleResult[]> {
  const results: CycleResult[] = [];
  for (const matchId of await matchesInImportWindow(db, deps.now)) {
    try {
      const ctx = await loadImportContext(db, matchId);
      const source = ctx.sources[Math.floor(deps.now.getTime() / CYCLE_MS) % ctx.sources.length];
      if (!source) {
        results.push({ matchId, outcome: "NO_LINKED_PLAYER" });
        continue;
      }
      const fetched = await deps.client.fetchPrivateBattles(decryptToken(deps.key, source.sealedToken));
      results.push({ matchId, outcome: await applyImport(db, ctx, source.userId, fetched) });
    } catch (error) {
      results.push({ matchId, outcome: "ERROR", error });
    }
  }
  return results;
}
