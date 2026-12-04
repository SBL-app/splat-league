/** Départage par groupes d'équipes à égalité, partagé entre le classement de saison et le classement suisse. */

/** Scinde chaque groupe (>= 2 équipes) en sous-groupes par clé décroissante ; ordre des groupes conservé. */
export function refine(groups: string[][], key: (id: string, group: string[]) => number): string[][] {
  return groups.flatMap((g) => {
    if (g.length < 2) return [g];
    const byKey = new Map<number, string[]>();
    for (const id of g) {
      const k = key(id, g);
      byKey.set(k, [...(byKey.get(k) ?? []), id]);
    }
    return [...byKey].sort((x, y) => y[0] - x[0]).map(([, ids]) => ids);
  });
}

/** Chaque scission change les groupes : on réapplique le critère jusqu'à stabilité. */
export function untilStable(groups: string[][], key: (id: string, group: string[]) => number): string[][] {
  for (let n = groups.length; ; n = groups.length) {
    groups = refine(groups, key);
    if (groups.length === n) return groups;
  }
}
