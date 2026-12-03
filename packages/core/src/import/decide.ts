export type MatchScore = { a: number; b: number };

export type ImportDecision = "VALIDATE" | "VALIDATE_DIVERGENT" | "DISPUTE_UNREGISTERED" | "DISPUTE_IMPORTS";

const same = (x: MatchScore, y: MatchScore) => x.a === y.a && x.b === y.b;

/**
 * Sort d'un résultat importé complet. Joueur non inscrit ou second import divergent → litige staff.
 * Score saisi à la main divergent → l'import fait foi, validation avec notification capitaines + staff.
 */
export function decideImport(input: {
  imported: MatchScore;
  manual?: MatchScore;
  otherImport?: MatchScore;
  hasUnregistered?: boolean;
}): ImportDecision {
  if (input.hasUnregistered) return "DISPUTE_UNREGISTERED";
  if (input.otherImport && !same(input.imported, input.otherImport)) return "DISPUTE_IMPORTS";
  if (input.manual && !same(input.imported, input.manual)) return "VALIDATE_DIVERGENT";
  return "VALIDATE";
}
