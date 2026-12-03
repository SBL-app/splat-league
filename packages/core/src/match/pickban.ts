import type { Result } from "../result";
import type { ModeId, StageId } from "../splatoon";
import { WINS_NEEDED, type Game, type Side } from "./score";

export type PickBanConfig = {
  game0Stage: StageId;
  game0Mode: ModeId;
  /** mode des manches 1..7 */
  modes: readonly ModeId[];
  pools: Readonly<Record<ModeId, readonly StageId[]>>;
  bansPerTurn: number;
};
export type PickBanPhase =
  | { kind: "awaiting_result"; game: number; stage: StageId }
  | { kind: "ban"; game: number; by: Side; remaining: number }
  | { kind: "pick"; game: number; by: Side }
  | { kind: "done"; winner: Side };
export type PickBanState = { config: PickBanConfig; games: Game[]; bans: StageId[]; phase: PickBanPhase };
export type PickBanAction =
  | { type: "result"; winner: Side }
  | { type: "ban"; by: Side; stage: StageId }
  | { type: "pick"; by: Side; stage: StageId }
  | { type: "timeout" };
export type PickBanError = "WRONG_PHASE" | "WRONG_SIDE" | "STAGE_UNAVAILABLE" | "BAN_WOULD_EMPTY_POOL";

const other = (s: Side): Side => (s === "A" ? "B" : "A");
const err = (error: PickBanError) => ({ ok: false, error }) as const;

export function startPickBan(config: PickBanConfig): PickBanState {
  if (config.modes.length !== 7) throw new Error(`PickBanConfig.modes must have 7 entries, got ${config.modes.length}`);
  for (const m of new Set(config.modes)) {
    if (!(config.pools[m]?.length > 0)) throw new Error(`PickBanConfig: empty stage pool for mode ${m}`);
  }
  return { config, games: [], bans: [], phase: { kind: "awaiting_result", game: 0, stage: config.game0Stage } };
}

export function availableStages(state: PickBanState): StageId[] {
  const { phase, config, games, bans } = state;
  if (phase.kind !== "ban" && phase.kind !== "pick") return [];
  const pool = config.pools[config.modes[phase.game - 1]!];
  const unplayed = pool.filter((s) => !games.some((g) => g.stage === s) && !bans.includes(s));
  return unplayed.length > 0 ? unplayed : pool.filter((s) => !bans.includes(s));
}

function afterPick(state: PickBanState, stage: StageId): PickBanState {
  const { game } = state.phase as { game: number };
  return { ...state, phase: { kind: "awaiting_result", game, stage } };
}

function toPick(state: PickBanState): PickBanState {
  const { phase } = state as { phase: { game: number; by: Side } };
  return { ...state, phase: { kind: "pick", game: phase.game, by: other(phase.by) } };
}

/** Phase de ban avec <= 1 carte disponible : plus rien à bannir, on passe directement au pick. */
function skipBansIfDeadEnd(state: PickBanState): PickBanState {
  return state.phase.kind === "ban" && availableStages(state).length <= 1 ? toPick(state) : state;
}

export function applyPickBan(
  state: PickBanState,
  action: PickBanAction,
  rng: () => number = Math.random,
): Result<PickBanState, PickBanError> {
  const { phase, config } = state;
  const ok = (value: PickBanState) => ({ ok: true, value }) as const;

  if (action.type === "result") {
    if (phase.kind !== "awaiting_result") return err("WRONG_PHASE");
    const mode = phase.game === 0 ? config.game0Mode : config.modes[phase.game - 1]!;
    const games = [...state.games, { number: phase.game, mode, stage: phase.stage, winner: action.winner }];
    const wins = games.filter((g) => g.number >= 1 && g.winner === action.winner).length;
    const base = { ...state, games, bans: [] };
    if (wins >= WINS_NEEDED) return ok({ ...base, phase: { kind: "done", winner: action.winner } });
    const game = phase.game + 1;
    if (config.bansPerTurn === 0) return ok({ ...base, phase: { kind: "pick", game, by: other(action.winner) } });
    return ok(skipBansIfDeadEnd({ ...base, phase: { kind: "ban", game, by: action.winner, remaining: config.bansPerTurn } }));
  }

  if (phase.kind === "awaiting_result" || phase.kind === "done") return err("WRONG_PHASE");

  if (action.type === "timeout") {
    if (phase.kind === "ban") return ok(toPick(state));
    const avail = availableStages(state);
    return ok(afterPick(state, avail[Math.floor(rng() * avail.length)]!));
  }

  if (action.type !== phase.kind) return err("WRONG_PHASE");
  if (action.by !== phase.by) return err("WRONG_SIDE");
  const avail = availableStages(state);
  if (!avail.includes(action.stage)) return err("STAGE_UNAVAILABLE");

  if (action.type === "pick") return ok(afterPick(state, action.stage));
  if (avail.length === 1) return err("BAN_WOULD_EMPTY_POOL");
  const bans = [...state.bans, action.stage];
  return ok(
    phase.kind === "ban" && phase.remaining > 1
      ? skipBansIfDeadEnd({ ...state, bans, phase: { ...phase, remaining: phase.remaining - 1 } })
      : toPick({ ...state, bans }),
  );
}
