/** Joueur tel que vu dans une partie importée : id npln stable et pseudo en jeu `nom#1234`. */
export type ImportedPlayer = { nplnId: string; name: string };

/** Joueur du roster à la date du match, avec son historique daté de pseudos. */
export type RosterPlayer = {
  userId: string;
  nplnId: string | null;
  names: readonly { name: string; validFrom: Date }[];
};

/** Identification réussie ; `bindNpln` : l'id npln de la partie est à rattacher au joueur. */
export type Identified = { userId: string; bindNpln?: true };

function nameAt(p: RosterPlayer, at: Date): string | undefined {
  let current: { name: string; validFrom: Date } | undefined;
  for (const n of p.names) if (n.validFrom <= at && (!current || n.validFrom >= current.validFrom)) current = n;
  return current?.name;
}

/**
 * L'id npln fait foi s'il est connu. Sinon, un pseudo (en vigueur à la date de la partie) qui désigne
 * un seul joueur du roster encore sans id npln identifie ce joueur et rattache l'id npln.
 * Sinon `null` : joueur non inscrit.
 */
export function identifyPlayer(p: ImportedPlayer, roster: readonly RosterPlayer[], at: Date): Identified | null {
  const byNpln = roster.find((r) => r.nplnId === p.nplnId);
  if (byNpln) return { userId: byNpln.userId };
  const candidates = roster.filter((r) => r.nplnId === null && nameAt(r, at) === p.name);
  return candidates.length === 1 ? { userId: candidates[0]!.userId, bindNpln: true } : null;
}
