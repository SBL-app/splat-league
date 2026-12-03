import type { Result } from "../result";
import type { ModeId, StageId } from "../splatoon";

export type Side = "A" | "B";
/** number 0 = manche de pick/ban (non comptée), 1..7 = manches comptées */
export type Game = { number: number; mode: ModeId; stage: StageId; winner: Side };
export const WINS_NEEDED = 4;
export type ScoreError = "EMPTY" | "NON_CONSECUTIVE" | "GAME_AFTER_DECIDED" | "UNDECIDED";
type Score = { a: number; b: number; winner: Side };

export function computeScore(games: readonly Game[]): Result<Score, ScoreError> {
  const counted = games.filter((g) => g.number >= 1).sort((x, y) => x.number - y.number);
  if (counted.length === 0) return { ok: false, error: "EMPTY" };
  if (counted.some((g, i) => g.number !== i + 1)) return { ok: false, error: "NON_CONSECUTIVE" };
  const wins = { A: 0, B: 0 };
  for (const g of counted) {
    if (wins.A === WINS_NEEDED || wins.B === WINS_NEEDED) return { ok: false, error: "GAME_AFTER_DECIDED" };
    wins[g.winner]++;
  }
  if (wins.A < WINS_NEEDED && wins.B < WINS_NEEDED) return { ok: false, error: "UNDECIDED" };
  return { ok: true, value: { a: wins.A, b: wins.B, winner: wins.A === WINS_NEEDED ? "A" : "B" } };
}

export function forfeitScore(loser: Side): Score {
  return loser === "B" ? { a: WINS_NEEDED, b: 0, winner: "A" } : { a: 0, b: WINS_NEEDED, winner: "B" };
}
