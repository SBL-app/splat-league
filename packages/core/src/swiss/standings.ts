import { refine, untilStable } from "../tiebreak";

export type SwissResult =
  | { kind: "played"; teamA: string; teamB: string; scoreA: number; scoreB: number }
  | { kind: "not_played"; teamA: string; teamB: string }
  | { kind: "bye"; teamId: string };

export type SwissStandingRow = {
  teamId: string;
  /** Matchs réellement joués. Byes et matchs non joués exclus (sert à l'éligibilité). */
  played: number;
  byes: number;
  wins: number;
  losses: number;
  /** Somme des victoires des adversaires rencontrés. */
  buchholz: number;
  gamesWon: number;
  gamesLost: number;
  gameDiff: number;
  /** 1 = premier. Rang partagé en cas d'égalité non tranchée. */
  rank: number;
};

/** Un bye vaut une victoire 4-0 : il crédite les manches d'un forfait sans compter de match joué. */
export const BYE_GAMES_WON = 4;

/**
 * Classement des rondes suisses de pré-saison : victoires → Buchholz → différence de manches →
 * confrontation directe → rang partagé. Pas de points (3/0) : ce n'est pas la saison régulière.
 * L'égalité non tranchée reste partagée, sans alerte staff ni match de départage (pré-saison indicative).
 */
export function computeSwissStandings(teamIds: readonly string[], results: readonly SwissResult[]): SwissStandingRow[] {
  if (new Set(teamIds).size !== teamIds.length) throw new Error(`Identifiants d'équipe dupliqués: ${teamIds.join(", ")}`);

  const stats = new Map<string, SwissStandingRow>(
    teamIds.map((teamId) => [teamId, { teamId, played: 0, byes: 0, wins: 0, losses: 0, buchholz: 0, gamesWon: 0, gamesLost: 0, gameDiff: 0, rank: 0 }]),
  );
  // Adversaires appariés, matchs joués et non joués confondus ; un bye n'en apporte aucun.
  const opponents = new Map<string, string[]>(teamIds.map((teamId) => [teamId, []]));

  for (const r of results) {
    if (r.kind === "bye") {
      const t = stats.get(r.teamId);
      if (!t) throw new Error(`Bye avec équipe inconnue: ${r.teamId}`);
      t.byes++;
      t.wins++;
      t.gamesWon += BYE_GAMES_WON;
      continue;
    }
    const a = stats.get(r.teamA), b = stats.get(r.teamB);
    if (!a || !b) throw new Error(`Match avec équipe inconnue: ${r.teamA} / ${r.teamB}`);
    opponents.get(a.teamId)!.push(b.teamId);
    opponents.get(b.teamId)!.push(a.teamId);
    if (r.kind === "not_played") continue; // l'appariement compte pour le Buchholz, rien d'autre
    for (const [t, won, lost] of [[a, r.scoreA, r.scoreB], [b, r.scoreB, r.scoreA]] as const) {
      t.played++;
      t.gamesWon += won;
      t.gamesLost += lost;
      if (won > lost) t.wins++;
      else t.losses++;
    }
  }
  // Second passage : le Buchholz lit les victoires de tout le monde, byes inclus.
  for (const r of stats.values()) {
    r.gameDiff = r.gamesWon - r.gamesLost;
    r.buchholz = opponents.get(r.teamId)!.reduce((sum, opponentId) => sum + stats.get(opponentId)!.wins, 0);
  }

  // Victoires obtenues contre les membres du groupe, matchs joués uniquement.
  const headToHead = (id: string, group: string[]) =>
    results.reduce((sum, r) => {
      if (r.kind !== "played" || !group.includes(r.teamA) || !group.includes(r.teamB)) return sum;
      if (r.teamA === id) return sum + (r.scoreA > r.scoreB ? 1 : 0);
      if (r.teamB === id) return sum + (r.scoreB > r.scoreA ? 1 : 0);
      return sum;
    }, 0);

  let groups = [[...teamIds].sort()];
  groups = refine(groups, (id) => stats.get(id)!.wins);
  groups = refine(groups, (id) => stats.get(id)!.buchholz);
  groups = refine(groups, (id) => stats.get(id)!.gameDiff);
  groups = untilStable(groups, headToHead);

  const rows: SwissStandingRow[] = [];
  for (const g of groups) {
    const rank = rows.length + 1;
    for (const id of g) rows.push({ ...stats.get(id)!, rank });
  }
  return rows;
}
