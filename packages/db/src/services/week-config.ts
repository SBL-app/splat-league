import { MODES, STAGES, isStageId, type ModeId, type StageId } from "@splat-league/core";
import { and, asc, eq, inArray } from "drizzle-orm";
import type { Db } from "../client";
import { divisions, matches, weekGames, weekPools, weeks } from "../schema";

export type GameNumber = 1 | 2 | 3 | 4 | 5 | 6 | 7;
export type WeekPool = { mode: ModeId; allStages: true } | { mode: ModeId; allStages: false; stages: StageId[] };
export type WeekConfig =
  | { mapMode: "imposed"; games: { number: GameNumber; mode: ModeId; stage: StageId }[] }
  | {
      mapMode: "pickban";
      game0Stage: StageId;
      bansPerTurn: number;
      games: { number: GameNumber; mode: ModeId }[];
      pools: WeekPool[];
    };

export class InvalidWeekConfigError extends Error {
  constructor(reason: string) {
    super(`Invalid week config: ${reason}`);
    this.name = "InvalidWeekConfigError";
  }
}
export class InvalidGamesError extends Error {
  constructor(reason: string) {
    super(`Invalid games: ${reason}`);
    this.name = "InvalidGamesError";
  }
}
export class InvalidModeError extends Error {
  constructor(mode: string) {
    super(`Invalid mode "${mode}"`);
    this.name = "InvalidModeError";
  }
}
export class InvalidStageError extends Error {
  constructor(stage: string) {
    super(`Invalid stage "${stage}"`);
    this.name = "InvalidStageError";
  }
}
export class InvalidBansPerTurnError extends Error {
  constructor(n: number) {
    super(`bansPerTurn must be an integer between 0 and 3, got ${n}`);
    this.name = "InvalidBansPerTurnError";
  }
}
export class MissingPoolError extends Error {
  constructor(mode: string, reason: string) {
    super(`Pool for mode ${mode}: ${reason}`);
    this.name = "MissingPoolError";
  }
}
export class WeekNotFoundError extends Error {
  constructor(id: string) {
    super(`Week ${id} not found`);
    this.name = "WeekNotFoundError";
  }
}
export class WeekLockedError extends Error {
  constructor(weekId: string) {
    super(`Week ${weekId} has a match past scheduled; its rules cannot change`);
    this.name = "WeekLockedError";
  }
}

const modeIds = new Set<string>(MODES.map((m) => m.id));
const modeOrder = (m: string) => MODES.findIndex((x) => x.id === m);
const isMode = (m: string): m is ModeId => modeIds.has(m);

function checkMode(m: string): void {
  if (!isMode(m)) throw new InvalidModeError(m);
}
function checkStage(s: string): void {
  if (typeof s !== "string" || !isStageId(s)) throw new InvalidStageError(String(s));
}

/** Liste effective des cartes d'un mode en pick/ban (`allStages` → tous les STAGES). */
export function stagesForMode(config: WeekConfig, mode: ModeId): StageId[] {
  if (config.mapMode !== "pickban") return [];
  const pool = config.pools.find((p) => p.mode === mode);
  if (!pool) return [];
  return pool.allStages ? STAGES.map((s) => s.id) : [...pool.stages];
}

export function validateWeekConfig(config: WeekConfig): void {
  const numbers = config.games.map((g) => g.number).sort((a, b) => a - b);
  if (numbers.length !== 7 || numbers.some((n, i) => n !== i + 1)) {
    throw new InvalidGamesError("exactly 7 games numbered 1 to 7 are required");
  }
  for (const g of config.games) checkMode(g.mode);
  if (config.mapMode === "imposed") {
    for (const g of config.games) {
      if (!g.stage) throw new InvalidStageError(String(g.stage));
      checkStage(g.stage);
    }
    return;
  }
  if (config.mapMode !== "pickban") throw new InvalidWeekConfigError("unknown mapMode");
  checkStage(config.game0Stage);
  if (!Number.isInteger(config.bansPerTurn) || config.bansPerTurn < 0 || config.bansPerTurn > 3) {
    throw new InvalidBansPerTurnError(config.bansPerTurn);
  }
  const seen = new Set<string>();
  for (const p of config.pools) {
    checkMode(p.mode);
    if (seen.has(p.mode)) throw new MissingPoolError(p.mode, "duplicate pool");
    seen.add(p.mode);
    if (!p.allStages) {
      if (p.stages.length === 0) throw new MissingPoolError(p.mode, "empty stage list");
      for (const s of p.stages) checkStage(s);
    }
  }
  for (const m of new Set(config.games.map((g) => g.mode))) {
    if (!seen.has(m)) throw new MissingPoolError(m, "no pool for a mode used by games 1-7");
  }
}

type WeekRow = typeof weeks.$inferSelect;
type GameRow = typeof weekGames.$inferSelect;
type PoolRow = typeof weekPools.$inferSelect;

function buildConfig(week: WeekRow, games: GameRow[], pools: PoolRow[]): WeekConfig | null {
  if (games.length !== 7) return null;
  const sorted = [...games].sort((a, b) => a.number - b.number);
  if (week.mapMode === "imposed") {
    if (sorted.some((g) => !g.stage)) return null;
    return {
      mapMode: "imposed",
      games: sorted.map((g) => ({ number: g.number as GameNumber, mode: g.mode, stage: g.stage! })),
    };
  }
  if (!week.game0Stage) return null;
  return {
    mapMode: "pickban",
    game0Stage: week.game0Stage,
    bansPerTurn: week.bansPerTurn,
    games: sorted.map((g) => ({ number: g.number as GameNumber, mode: g.mode })),
    pools: [...pools]
      .sort((a, b) => modeOrder(a.mode) - modeOrder(b.mode))
      .map((p): WeekPool => (p.allStages ? { mode: p.mode, allStages: true } : { mode: p.mode, allStages: false, stages: p.stages as StageId[] })),
  };
}

/** `null` tant que les 7 manches ne sont pas configurées. */
export async function weekConfig(db: Db, weekId: string): Promise<WeekConfig | null> {
  const [week] = await db.select().from(weeks).where(eq(weeks.id, weekId));
  if (!week) return null;
  const games = await db
    .select()
    .from(weekGames)
    .where(and(eq(weekGames.weekId, weekId), eq(weekGames.organizationId, week.organizationId)))
    .orderBy(asc(weekGames.number));
  const pools = await db
    .select()
    .from(weekPools)
    .where(and(eq(weekPools.weekId, weekId), eq(weekPools.organizationId, week.organizationId)));
  return buildConfig(week, games, pools);
}

type Tx = Parameters<Parameters<Db["transaction"]>[0]>[0];

async function writeWeek(tx: Tx, week: WeekRow, config: WeekConfig): Promise<void> {
  const locked = await tx
    .select({ id: matches.id })
    .from(matches)
    .where(and(eq(matches.weekId, week.id), inArray(matches.status, ["in_progress", "awaiting_validation", "validated", "disputed", "staff_decision", "forfeit"])))
    .limit(1);
  if (locked.length > 0) throw new WeekLockedError(week.id);

  const pickban = config.mapMode === "pickban";
  await tx
    .update(weeks)
    .set({
      mapMode: config.mapMode,
      game0Mode: pickban ? "TW" : null,
      game0Stage: pickban ? config.game0Stage : null,
      bansPerTurn: pickban ? config.bansPerTurn : 1,
    })
    .where(eq(weeks.id, week.id));
  await tx.delete(weekGames).where(eq(weekGames.weekId, week.id));
  await tx.delete(weekPools).where(eq(weekPools.weekId, week.id));
  await tx.insert(weekGames).values(
    config.games.map((g) => ({
      organizationId: week.organizationId,
      weekId: week.id,
      number: g.number,
      mode: g.mode,
      stage: config.mapMode === "imposed" ? (g as { stage: StageId }).stage : null,
    })),
  );
  if (config.mapMode === "pickban") {
    await tx.insert(weekPools).values(
      config.pools.map((p) => ({
        organizationId: week.organizationId,
        weekId: week.id,
        mode: p.mode,
        allStages: p.allStages,
        stages: p.allStages ? [] : p.stages,
      })),
    );
  }
}

/** Remplace la configuration d'une semaine (une transaction). */
export async function setWeekConfig(db: Db, weekId: string, config: WeekConfig): Promise<void> {
  validateWeekConfig(config);
  await db.transaction(async (tx) => {
    const [week] = await tx.select().from(weeks).where(eq(weeks.id, weekId));
    if (!week) throw new WeekNotFoundError(weekId);
    await writeWeek(tx, week, config);
  });
}

/** Même configuration pour la semaine `weekIndex` de toutes les divisions de la saison. Renvoie le nombre de semaines modifiées. */
export async function setSeasonWeekConfig(
  db: Db,
  seasonId: string,
  weekIndex: number,
  config: WeekConfig,
): Promise<number> {
  validateWeekConfig(config);
  return db.transaction(async (tx) => {
    const rows = await tx
      .select({ week: weeks })
      .from(weeks)
      .innerJoin(divisions, eq(divisions.id, weeks.divisionId))
      .where(and(eq(divisions.seasonId, seasonId), eq(weeks.index, weekIndex)));
    for (const { week } of rows) await writeWeek(tx, week, config);
    return rows.length;
  });
}

export type WeekConfigState = "configured" | "partial" | "missing";
export type SeasonWeekConfigStatus = {
  index: number;
  startsAt: Date;
  endsAt: Date;
  kind: WeekRow["kind"];
  state: WeekConfigState;
};

export async function seasonWeeksConfigStatus(db: Db, seasonId: string): Promise<SeasonWeekConfigStatus[]> {
  const rows = await db
    .select({ week: weeks })
    .from(weeks)
    .innerJoin(divisions, eq(divisions.id, weeks.divisionId))
    .where(eq(divisions.seasonId, seasonId))
    .orderBy(asc(weeks.index));
  if (rows.length === 0) return [];
  const ids = rows.map((r) => r.week.id);
  const games = await db.select().from(weekGames).where(inArray(weekGames.weekId, ids));
  const pools = await db.select().from(weekPools).where(inArray(weekPools.weekId, ids));

  const byIndex = new Map<number, { rows: WeekRow[]; ok: number }>();
  for (const { week } of rows) {
    const cfg = buildConfig(
      week,
      games.filter((g) => g.weekId === week.id),
      pools.filter((p) => p.weekId === week.id),
    );
    const entry = byIndex.get(week.index) ?? { rows: [], ok: 0 };
    entry.rows.push(week);
    if (cfg) entry.ok++;
    byIndex.set(week.index, entry);
  }
  return [...byIndex.entries()].map(([index, { rows: ws, ok }]) => {
    const first = ws[0]!;
    return {
      index,
      startsAt: first.startsAt,
      endsAt: first.endsAt,
      kind: first.kind,
      state: ok === ws.length ? "configured" : ok === 0 ? "missing" : "partial",
    };
  });
}
