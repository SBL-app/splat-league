import type { ModeId, Side, StageId } from "@splat-league/core";
import { type SQL, and, asc, count, desc, eq, inArray, or, sql } from "drizzle-orm";
import type { Db } from "../client";
import { divisions, gamePlayers, games, matches, pickbanActions, pickbanKind, rosterEntries, seasonTeams } from "../schema";

/** Phase d'un match : la saison régulière inclut les matchs de départage. */
export type Phase = "regular" | "playoff";
const PHASE_KINDS = { regular: ["regular", "tiebreak"], playoff: ["playoff"] } as const;

/** Périmètre : organisation, saison (absente = cumul toutes saisons), phase (absente = toutes). */
export interface StatsScope {
  organizationId: string;
  seasonId?: string;
  phase?: Phase;
}

export interface WinRate {
  played: number;
  won: number;
}

/**
 * Manches comptées : matchs validés de tout type (forfaits exclus, aucune manche jouée), manche 0 incluse.
 * Requiert la jointure `divisions` pour le filtre saison.
 */
function scoped(s: StatsScope, divisionId?: string): SQL {
  return and(
    eq(matches.organizationId, s.organizationId),
    eq(matches.status, "validated"),
    s.seasonId ? eq(divisions.seasonId, s.seasonId) : undefined,
    s.phase ? inArray(matches.kind, [...PHASE_KINDS[s.phase]]) : undefined,
    divisionId ? eq(matches.divisionId, divisionId) : undefined,
  )!;
}

const rows = count();
const wonBy = (side: SQL<Side> | typeof gamePlayers.side) => sql<number>`count(*) filter (where ${games.winner} = ${side})`.mapWith(Number);
const sumRates = (rates: readonly WinRate[]): WinRate =>
  rates.reduce((acc, r) => ({ played: acc.played + r.played, won: acc.won + r.won }), { played: 0, won: 0 });

export interface TeamStats {
  overall: WinRate;
  byMode: ({ mode: ModeId } & WinRate)[];
  byStage: ({ stage: StageId } & WinRate)[];
  /** Cartes choisies (hors tirage au hasard après délai) et bannies (hors « pas de ban »). */
  picks: StageCount[];
  bans: StageCount[];
}

export interface StageCount {
  stage: StageId;
  count: number;
}

/** Choix ou bans réels : le délai expiré donne « pas de ban » ou une carte tirée au hasard, non comptés. */
type PickbanKind = (typeof pickbanKind.enumValues)[number];
const chosen = (kind: PickbanKind) =>
  and(eq(pickbanActions.kind, kind), eq(pickbanActions.timedOut, false), sql`${pickbanActions.stage} is not null`);

/** Stats d'une équipe (toutes ses inscriptions de saison), sur le périmètre donné. */
export async function teamStats(db: Db, s: StatsScope & { teamId: string }): Promise<TeamStats> {
  const teamIn = or(eq(seasonTeams.id, matches.teamAId), eq(seasonTeams.id, matches.teamBId));
  const side = sql<Side>`case when ${matches.teamAId} = ${seasonTeams.id} then 'A' else 'B' end`;
  const teamGames = (key: typeof games.mode | typeof games.stage) =>
    db
      .select({ key, played: rows, won: wonBy(side) })
      .from(games)
      .innerJoin(matches, eq(matches.id, games.matchId))
      .innerJoin(divisions, eq(divisions.id, matches.divisionId))
      .innerJoin(seasonTeams, and(eq(seasonTeams.teamId, s.teamId), teamIn))
      .where(scoped(s))
      .groupBy(key)
      .orderBy(desc(rows), asc(key));

  const teamChoices = (kind: PickbanKind) =>
    db
      .select({ stage: sql<StageId>`${pickbanActions.stage}`, count: rows })
      .from(pickbanActions)
      .innerJoin(matches, eq(matches.id, pickbanActions.matchId))
      .innerJoin(divisions, eq(divisions.id, matches.divisionId))
      .innerJoin(seasonTeams, and(eq(seasonTeams.teamId, s.teamId), teamIn))
      .where(and(scoped(s), chosen(kind), eq(pickbanActions.side, side)))
      .groupBy(pickbanActions.stage)
      .orderBy(desc(rows), asc(pickbanActions.stage));

  const [modes, stages, picks, bans] = await Promise.all([
    teamGames(games.mode), teamGames(games.stage), teamChoices("pick"), teamChoices("ban"),
  ]);
  const byMode = modes.map(({ key, ...r }) => ({ mode: key as ModeId, ...r }));
  return { overall: sumRates(byMode), byMode, byStage: stages.map(({ key, ...r }) => ({ stage: key, ...r })), picks, bans };
}

export interface DivisionStats {
  /** Méta : par carte, manches jouées, choix et bans ; tri par manches jouées décroissantes. */
  stages: { stage: StageId; played: number; picked: number; banned: number }[];
}

/** Stats d'une division ou d'une saison. */
export async function divisionStats(
  db: Db, s: StatsScope & ({ divisionId: string } | { seasonId: string }),
): Promise<DivisionStats> {
  const where = scoped(s, "divisionId" in s ? s.divisionId : undefined);
  const choices = (kind: PickbanKind) =>
    db
      .select({ stage: sql<StageId>`${pickbanActions.stage}`, count: rows })
      .from(pickbanActions)
      .innerJoin(matches, eq(matches.id, pickbanActions.matchId))
      .innerJoin(divisions, eq(divisions.id, matches.divisionId))
      .where(and(where, chosen(kind)))
      .groupBy(pickbanActions.stage);
  const [plays, picks, bans] = await Promise.all([
    db
      .select({ stage: games.stage, count: rows })
      .from(games)
      .innerJoin(matches, eq(matches.id, games.matchId))
      .innerJoin(divisions, eq(divisions.id, matches.divisionId))
      .where(where)
      .groupBy(games.stage),
    choices("pick"),
    choices("ban"),
  ]);
  const byStage = new Map<StageId, DivisionStats["stages"][number]>();
  const entry = (stage: StageId) => byStage.get(stage) ?? byStage.set(stage, { stage, played: 0, picked: 0, banned: 0 }).get(stage)!;
  for (const r of plays) entry(r.stage).played = r.count;
  for (const r of picks) entry(r.stage).picked = r.count;
  for (const r of bans) entry(r.stage).banned = r.count;
  return { stages: [...byStage.values()].sort((a, b) => b.played - a.played || a.stage.localeCompare(b.stage)) };
}

export interface PlayerStats {
  overall: WinRate;
  byMode: ({ mode: ModeId } & WinRate)[];
  byStage: ({ stage: StageId } & WinRate)[];
  /**
   * Base de calcul, sur les manches de ses équipes pendant son appartenance au roster :
   * « basé sur `knownGames` manches sur `teamGames` ». `knownGames` = 0 : aucun match importé.
   */
  base: { knownGames: number; teamGames: number };
}

/** Stats d'un joueur : uniquement les manches à composition connue (import SplatNet 3, ADR 0001). */
export async function playerStats(db: Db, s: StatsScope & { userId: string }): Promise<PlayerStats> {
  const playerGames = (key: typeof games.mode | typeof games.stage) =>
    db
      .select({ key, played: rows, won: wonBy(gamePlayers.side) })
      .from(gamePlayers)
      .innerJoin(games, and(eq(games.matchId, gamePlayers.matchId), eq(games.number, gamePlayers.gameNumber)))
      .innerJoin(matches, eq(matches.id, games.matchId))
      .innerJoin(divisions, eq(divisions.id, matches.divisionId))
      .where(and(scoped(s), eq(gamePlayers.userId, s.userId)))
      .groupBy(key)
      .orderBy(desc(rows), asc(key));

  const teamSide = sql`case when ${matches.teamAId} = ${rosterEntries.seasonTeamId} then 'A' else 'B' end`;
  const known = sql`exists (select 1 from ${gamePlayers} where ${gamePlayers.matchId} = ${games.matchId}
    and ${gamePlayers.gameNumber} = ${games.number} and ${gamePlayers.side} = ${teamSide})`;
  const base = db
    .select({ teamGames: rows, knownGames: sql<number>`count(*) filter (where ${known})`.mapWith(Number) })
    .from(games)
    .innerJoin(matches, eq(matches.id, games.matchId))
    .innerJoin(divisions, eq(divisions.id, matches.divisionId))
    .innerJoin(
      rosterEntries,
      and(
        eq(rosterEntries.userId, s.userId),
        or(eq(rosterEntries.seasonTeamId, matches.teamAId), eq(rosterEntries.seasonTeamId, matches.teamBId)),
        // ponytail: appartenance datée par l'heure prévue du match ; un match validé sans heure sort de la base.
        sql`${matches.scheduledAt} >= ${rosterEntries.joinedAt}`,
        sql`(${rosterEntries.leftAt} is null or ${matches.scheduledAt} < ${rosterEntries.leftAt})`,
      ),
    )
    .where(scoped(s));

  const [modes, stages, [b]] = await Promise.all([playerGames(games.mode), playerGames(games.stage), base]);
  const byMode = modes.map(({ key, ...r }) => ({ mode: key as ModeId, ...r }));
  return {
    overall: sumRates(byMode), byMode, byStage: stages.map(({ key, ...r }) => ({ stage: key, ...r })),
    base: { knownGames: b!.knownGames, teamGames: b!.teamGames },
  };
}
