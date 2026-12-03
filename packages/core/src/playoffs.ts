import type { Side } from "./match/score";
import type { Result } from "./result";
import type { Pairing } from "./schedule/round-robin";
import type { StandingRow } from "./standings";

export const PLAYOFF_SIZES = [2, 4, 8] as const;
export type PlayoffSize = (typeof PLAYOFF_SIZES)[number];
export type PlayoffError = "INVALID_SIZE" | "NOT_ENOUGH_TEAMS" | "UNRESOLVED_TIE";

export function isPlayoffSize(n: number): n is PlayoffSize {
  return (PLAYOFF_SIZES as readonly number[]).includes(n);
}

/** Nombre de tours (= semaines) d'un tableau à élimination simple de n équipes. */
export function playoffRounds(n: PlayoffSize): number {
  return Math.log2(n);
}

/**
 * Premier tour en élimination simple : seed 1 contre N, 2 contre N-1…, ordonné pour que 1 et 2
 * ne puissent se rencontrer qu'en finale (ordre de tableau 1,8,4,5,2,7,3,6). Le mieux classé reçoit.
 * `standings` : classement final ordonné. Refus si égalité non tranchée à la limite du top N.
 */
export function firstPlayoffRound(
  standings: readonly Pick<StandingRow, "teamId" | "rank">[],
  n: number,
): Result<Pairing[], PlayoffError> {
  if (!isPlayoffSize(n)) return { ok: false, error: "INVALID_SIZE" };
  if (standings.length < n) return { ok: false, error: "NOT_ENOUGH_TEAMS" };
  if (standings[n]?.rank === standings[n - 1]!.rank) return { ok: false, error: "UNRESOLVED_TIE" };

  let seeds = [1];
  while (seeds.length < n) seeds = seeds.flatMap((s) => [s, 2 * seeds.length + 1 - s]);
  const team = (seed: number) => standings[seed - 1]!.teamId;
  return {
    ok: true,
    value: Array.from({ length: n / 2 }, (_, i) => ({ home: team(seeds[2 * i]!), away: team(seeds[2 * i + 1]!) })),
  };
}

export type PlayoffMatch = Pairing & { winner: Side | null };

/**
 * Tour suivant à partir du tour courant (dans l'ordre du tableau) : vainqueurs appariés deux à deux.
 * null tant qu'un match du tour n'a pas de vainqueur ; [] après la finale.
 */
export function nextPlayoffRound(round: readonly PlayoffMatch[]): Pairing[] | null {
  if (round.some((m) => m.winner === null)) return null;
  const winners = round.map((m) => (m.winner === "A" ? m.home : m.away));
  return Array.from({ length: Math.floor(winners.length / 2) }, (_, i) => ({ home: winners[2 * i]!, away: winners[2 * i + 1]! }));
}
