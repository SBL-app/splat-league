export type Pairing = { home: string; away: string };
export type Round = { pairings: Pairing[]; bye: string | null };

/** Méthode du cercle. Lance si < 2 équipes ou identifiants dupliqués. */
export function generateRoundRobin(teamIds: readonly string[]): Round[] {
  if (teamIds.length < 2) throw new Error("At least 2 teams required");
  if (new Set(teamIds).size !== teamIds.length) throw new Error("Duplicate team ids");

  const slots: (string | null)[] = [...teamIds];
  if (slots.length % 2) slots.push(null); // fantôme : son adversaire est exempt
  const n = slots.length;

  return Array.from({ length: n - 1 }, (_, r) => {
    const pairings: Pairing[] = [];
    let bye: string | null = null;
    for (let i = 0; i < n / 2; i++) {
      const a = slots[i]!;
      const b = slots[n - 1 - i]!;
      const flip = (r + i) % 2 === 1; // alterne domicile/extérieur
      const [home, away] = flip ? [b, a] : [a, b];
      if (home === null) bye = away;
      else if (away === null) bye = home;
      else pairings.push({ home, away });
    }
    slots.splice(1, 0, slots.pop()!); // rotation, slots[0] fixe
    return { pairings, bye };
  });
}
