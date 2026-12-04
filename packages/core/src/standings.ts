import { refine, untilStable } from "./tiebreak";

export type MatchKind = "regular" | "tiebreak" | "playoff";
export type PlayedMatch = { kind: MatchKind; teamA: string; teamB: string; scoreA: number; scoreB: number };
export type StandingRow = {
  teamId: string; played: number; wins: number; losses: number; points: number;
  gamesWon: number; gamesLost: number; gameDiff: number; rank: number;
  /** égalité non résolue ; ne déclencher une alerte staff qu'à la clôture de la saison */
  tiedNeedsStaff: boolean;
};
export const POINTS_WIN = 3;
export const POINTS_LOSS = 0;

export function computeStandings(teamIds: readonly string[], matches: readonly PlayedMatch[]): StandingRow[] {
  const stats = new Map<string, StandingRow>(
    teamIds.map((teamId) => [teamId, { teamId, played: 0, wins: 0, losses: 0, points: 0, gamesWon: 0, gamesLost: 0, gameDiff: 0, rank: 0, tiedNeedsStaff: false }]),
  );
  for (const m of matches) {
    const a = stats.get(m.teamA), b = stats.get(m.teamB);
    if (!a || !b) throw new Error(`Match avec équipe inconnue: ${m.teamA} / ${m.teamB}`);
    if (m.kind !== "regular") continue; // départage et playoffs : hors points et manches
    for (const [t, won, lost] of [[a, m.scoreA, m.scoreB], [b, m.scoreB, m.scoreA]] as const) {
      t.played++;
      t.gamesWon += won;
      t.gamesLost += lost;
      if (won > lost) { t.wins++; t.points += POINTS_WIN; } else { t.losses++; t.points += POINTS_LOSS; }
    }
  }
  for (const r of stats.values()) r.gameDiff = r.gamesWon - r.gamesLost;

  // Résultats d'un côté contre l'autre au sein d'un groupe, pour un type de match donné.
  const within = (kind: PlayedMatch["kind"], group: string[], value: (own: number, other: number) => number) => (id: string) =>
    matches.reduce((sum, m) => {
      if (m.kind !== kind || !group.includes(m.teamA) || !group.includes(m.teamB)) return sum;
      if (m.teamA === id) return sum + value(m.scoreA, m.scoreB);
      if (m.teamB === id) return sum + value(m.scoreB, m.scoreA);
      return sum;
    }, 0);

  let groups = [[...teamIds].sort()];
  groups = refine(groups, (id) => stats.get(id)!.points);
  groups = refine(groups, (id) => stats.get(id)!.gameDiff);
  groups = untilStable(groups, (id, g) => within("regular", g, (o, p) => (o > p ? POINTS_WIN : POINTS_LOSS))(id));
  groups = untilStable(groups, (id, g) => within("tiebreak", g, (o, p) => (o > p ? 1 : 0))(id));

  const rows: StandingRow[] = [];
  for (const g of groups) {
    const rank = rows.length + 1;
    for (const id of g) rows.push({ ...stats.get(id)!, rank, tiedNeedsStaff: g.length > 1 });
  }
  return rows;
}
