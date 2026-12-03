export type Pairing = { home: string; away: string };
export type Round = { pairings: Pairing[]; bye: string | null };

/**
 * Méthode du cercle (polygone) : n pair → pivot = dernière équipe ; n impair → le pivot est un fantôme
 * (son adversaire est exempt). Ronde r : les équipes i, j < m (m = N-1) se rencontrent si i + j ≡ r (mod m),
 * i = j rencontre le pivot. Domicile = j dans les (m-1)/2 résidus qui suivent i : chaque équipe est
 * exactement équilibrée hors pivot, le pivot alterne par ronde → |domicile − extérieur| ≤ 1 (0 si n impair).
 * Lance si < 2 équipes ou identifiants dupliqués.
 */
export function generateRoundRobin(teamIds: readonly string[]): Round[] {
  if (teamIds.length < 2) throw new Error("At least 2 teams required");
  if (new Set(teamIds).size !== teamIds.length) throw new Error("Duplicate team ids");

  const size = teamIds.length + (teamIds.length % 2); // N pair
  const m = size - 1;
  const id = (k: number): string | null => teamIds[k] ?? null; // k >= n → fantôme

  return Array.from({ length: m }, (_, r) => {
    const pairings: Pairing[] = [];
    let bye: string | null = null;
    for (let i = 0; i < m; i++) {
      const j = (((r - i) % m) + m) % m;
      let home: string | null;
      let away: string | null;
      if (i === j) [home, away] = r % 2 === 0 ? [id(i), id(m)] : [id(m), id(i)];
      else if (i < j) [home, away] = (j - i + m) % m <= (m - 1) / 2 ? [id(i), id(j)] : [id(j), id(i)];
      else continue;
      if (home === null || away === null) bye = home ?? away;
      else pairings.push({ home, away });
    }
    return { pairings, bye };
  });
}
