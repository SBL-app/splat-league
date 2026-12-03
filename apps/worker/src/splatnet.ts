import type { FetchedBattle } from "@splat-league/db";

export type { FetchedBattle };

/**
 * Client SplatNet 3. Seule l'implémentation réelle (nxapi-znca-api, jeton `f`) parle au réseau ;
 * les tests utilisent un client factice.
 */
export interface SplatNetClient {
  /** Dernières parties privées (50 max côté SplatNet) du joueur lié, normalisées + JSON brut. */
  fetchPrivateBattles(sessionToken: string): Promise<FetchedBattle[]>;
}
