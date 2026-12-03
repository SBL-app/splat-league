import { WINS_NEEDED, type Side } from "../match/score";
import type { ModeId, StageId } from "../splatoon";
import { identifyPlayer, type ImportedPlayer, type RosterPlayer } from "./identify";

/** Manche attendue : mode imposé, carte imposée ou choisie en pick/ban (`null` = pas encore connue). */
export type ExpectedGame = { number: number; mode: ModeId; stage: StageId | null };

/** Partie privée importée, normalisée : deux équipes de 4 et l'index de l'équipe gagnante. */
export type ImportedBattle = {
  id: string;
  playedAt: Date;
  mode: ModeId;
  stage: StageId;
  teams: readonly [readonly ImportedPlayer[], readonly ImportedPlayer[]];
  winner: 0 | 1;
};

export type AssociatedGame = {
  number: number;
  battleId: string;
  mode: ModeId;
  stage: StageId;
  winner: Side;
  /** Joueurs identifiés de chaque côté (les non inscrits n'y figurent pas). */
  composition: Record<Side, string[]>;
};

export type Unregistered = { gameNumber: number; side: Side; player: ImportedPlayer };

export type Association = {
  games: AssociatedGame[];
  unregistered: Unregistered[];
  nplnBindings: { userId: string; nplnId: string }[];
  /** Un vainqueur à 4 manches est associé. */
  complete: boolean;
};

const SIDES = ["A", "B"] as const;

/**
 * Associe les parties importées aux manches du match, dans l'ordre chronologique.
 * Une partie est associée à la prochaine manche attendue si son mode et sa carte correspondent
 * et si chaque équipe compte au moins un joueur reconnu du roster correspondant ; sinon elle est ignorée
 * (partie d'entraînement). `forced` (sélection staff) : toutes les parties fournies sont prises dans l'ordre
 * (la manche 0 seulement si le mode correspond).
 * S'arrête dès qu'une équipe a gagné 4 manches comptées (la manche 0 ne compte pas).
 */
export function associateGames(input: {
  expected: readonly ExpectedGame[];
  rosters: Record<Side, readonly RosterPlayer[]>;
  battles: readonly ImportedBattle[];
  forced?: boolean;
}): Association {
  // Copie locale : un id npln rattaché dans une manche sert à identifier les manches suivantes.
  const rosters = { A: input.rosters.A.map((p) => ({ ...p })), B: input.rosters.B.map((p) => ({ ...p })) };
  const out: Association = { games: [], unregistered: [], nplnBindings: [], complete: false };
  const wins = { A: 0, B: 0 };
  const battles = [...input.battles].sort((x, y) => x.playedAt.getTime() - y.playedAt.getTime());

  const fits = (b: ImportedBattle, g: ExpectedGame | undefined) =>
    !!g && b.mode === g.mode && (input.forced || g.stage === null || b.stage === g.stage);
  let pos = 0;

  for (const b of battles) {
    if (out.complete) break;
    // Manche 0 sans partie correspondante (non jouée, ou non sélectionnée par le staff) : on passe aux manches comptées.
    const g0 = input.expected[pos];
    if (g0?.number === 0 && (input.forced ? b.mode !== g0.mode : !fits(b, g0) && fits(b, input.expected[pos + 1]))) pos++;
    const next = input.expected[pos];
    if (!next) break;
    if (!input.forced && !fits(b, next)) continue;

    // Identification sur les deux rosters : un pseudo porté des deux côtés reste ambigu.
    const both = [...rosters.A, ...rosters.B];
    const identify = (p: ImportedPlayer, side: Side) => {
      const id = identifyPlayer(p, both, b.playedAt);
      return id && rosters[side].some((r) => r.userId === id.userId) ? id : null;
    };
    const known = (team: readonly ImportedPlayer[], side: Side) => team.filter((p) => identify(p, side)).length;
    const [t0, t1] = b.teams;
    const t0IsA = known(t0, "A") + known(t1, "B") >= known(t0, "B") + known(t1, "A");
    const teams: Record<Side, readonly ImportedPlayer[]> = t0IsA ? { A: t0, B: t1 } : { A: t1, B: t0 };
    if (!input.forced && (known(teams.A, "A") === 0 || known(teams.B, "B") === 0)) continue;

    const composition: Record<Side, string[]> = { A: [], B: [] };
    for (const side of SIDES) {
      for (const p of teams[side]) {
        const id = identify(p, side);
        if (!id) {
          out.unregistered.push({ gameNumber: next.number, side, player: p });
          continue;
        }
        composition[side].push(id.userId);
        if (id.bindNpln) {
          rosters[side].find((r) => r.userId === id.userId)!.nplnId = p.nplnId;
          out.nplnBindings.push({ userId: id.userId, nplnId: p.nplnId });
        }
      }
    }

    const winner: Side = (b.winner === 0) === t0IsA ? "A" : "B";
    pos++;
    out.games.push({ number: next.number, battleId: b.id, mode: b.mode, stage: b.stage, winner, composition });
    if (next.number >= 1 && ++wins[winner] === WINS_NEEDED) out.complete = true;
  }
  return out;
}
