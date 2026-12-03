import {
  buildSeasonWeeks, computeScore, computeStandings, firstPlayoffRound, forfeitScore, isPlayoffSize, nextPlayoffRound,
  playoffRounds, type Pairing, type PlayoffError,
} from "@splat-league/core";
import { and, asc, eq, inArray } from "drizzle-orm";
import type { Db } from "../client";
import { divisions, games, matches, organizations, seasonTeams, seasons, weeks } from "../schema";

export type PlayoffsErrorCode =
  | PlayoffError | "DIVISION_NOT_FOUND" | "SEASON_NOT_RUNNING" | "DISABLED" | "ALREADY_STARTED" | "REGULAR_SEASON_NOT_OVER";

export class PlayoffsError extends Error {
  constructor(readonly code: PlayoffsErrorCode, divisionId: string) {
    super(`Playoffs ${code} (division ${divisionId})`);
    this.name = "PlayoffsError";
  }
}

type Match = typeof matches.$inferSelect;

/** Insère les matchs d'un tour de playoffs dans sa semaine, dans l'ordre du tableau. */
function insertPlayoffRound(db: Db, week: { id: string; organizationId: string; divisionId: string }, round: number, pairings: Pairing[]) {
  return db.insert(matches).values(
    pairings.map((p, position) => ({
      organizationId: week.organizationId, divisionId: week.divisionId, weekId: week.id, originalWeekId: week.id,
      teamAId: p.home, teamBId: p.away, kind: "playoff" as const, playoffRound: round, playoffPosition: position,
    })),
  );
}

async function loadDivision(db: Db, divisionId: string) {
  const [row] = await db
    .select({ division: divisions, season: seasons, timezone: organizations.timezone })
    .from(divisions)
    .innerJoin(seasons, eq(seasons.id, divisions.seasonId))
    .innerJoin(organizations, eq(organizations.id, seasons.organizationId))
    .where(eq(divisions.id, divisionId));
  if (!row) throw new PlayoffsError("DIVISION_NOT_FOUND", divisionId);
  return row;
}

const divisionWeeks = (db: Db, divisionId: string) =>
  db.select().from(weeks).where(eq(weeks.divisionId, divisionId)).orderBy(asc(weeks.index));

const isConcluded = (m: Match) => m.status === "validated" || m.status === "forfeit";

/** Score des matchs terminés (validés ou forfait), par id de match. */
async function scores(db: Db, ms: readonly Match[]) {
  const done = ms.filter(isConcluded);
  const gs = done.length ? await db.select().from(games).where(inArray(games.matchId, done.map((m) => m.id))) : [];
  return new Map(
    done.map((m) => {
      if (m.status === "forfeit") return [m.id, forfeitScore(m.forfeitLoser!)];
      const s = computeScore(gs.filter((g) => g.matchId === m.id));
      if (!s.ok) throw new Error(`Match ${m.id} validé avec un score invalide: ${s.error}`);
      return [m.id, s.value];
    }),
  );
}

/** Configure les playoffs d'une division (top N, null = désactivés), jusqu'au démarrage des playoffs. */
export async function setDivisionPlayoffs(db: Db, divisionId: string, teams: number | null): Promise<void> {
  await db.transaction(async (tx) => {
    await loadDivision(tx, divisionId);
    if ((await divisionWeeks(tx, divisionId)).some((w) => w.kind === "playoff")) {
      throw new PlayoffsError("ALREADY_STARTED", divisionId);
    }
    if (teams !== null) {
      if (!isPlayoffSize(teams)) throw new PlayoffsError("INVALID_SIZE", divisionId);
      const count = (await tx.select({ id: seasonTeams.id }).from(seasonTeams).where(eq(seasonTeams.divisionId, divisionId))).length;
      if (teams > count) throw new PlayoffsError("NOT_ENOUGH_TEAMS", divisionId);
    }
    await tx.update(divisions).set({ playoffTeams: teams }).where(eq(divisions.id, divisionId));
  });
}

/**
 * Clôture de la saison régulière : crée les ⌈log₂ N⌉ semaines de playoffs après les semaines existantes
 * (rattrapage, départage) et le premier tour, seedé sur le classement final.
 */
export async function startPlayoffs(db: Db, divisionId: string): Promise<{ weeks: number; matches: number }> {
  return db.transaction(async (tx) => {
    const { division, season, timezone } = await loadDivision(tx, divisionId);
    if (season.status !== "running") throw new PlayoffsError("SEASON_NOT_RUNNING", divisionId);
    const n = division.playoffTeams;
    if (n === null || !isPlayoffSize(n)) throw new PlayoffsError("DISABLED", divisionId);
    const existingWeeks = await divisionWeeks(tx, divisionId);
    if (existingWeeks.some((w) => w.kind === "playoff")) throw new PlayoffsError("ALREADY_STARTED", divisionId);

    const ms = await tx.select().from(matches).where(eq(matches.divisionId, divisionId));
    if (!ms.every(isConcluded)) throw new PlayoffsError("REGULAR_SEASON_NOT_OVER", divisionId);
    const teamIds = (await tx.select({ id: seasonTeams.id }).from(seasonTeams).where(eq(seasonTeams.divisionId, divisionId))).map((t) => t.id);
    const byId = await scores(tx, ms);
    const standings = computeStandings(
      teamIds,
      ms.map((m) => ({ kind: m.kind, teamA: m.teamAId, teamB: m.teamBId, scoreA: byId.get(m.id)!.a, scoreB: byId.get(m.id)!.b })),
    );
    const first = firstPlayoffRound(standings, n);
    if (!first.ok) throw new PlayoffsError(first.error, divisionId);

    // ponytail: suppose les semaines consécutives depuis firstMonday (index i = lundi + i-1 semaines) ;
    // on réutilise le calcul de bornes DST-safe et on garde les k semaines suivant la dernière.
    const lastIndex = existingWeeks.at(-1)?.index ?? 0;
    const rounds = playoffRounds(n);
    const bounds = buildSeasonWeeks(season.firstMonday, lastIndex + rounds - 1, 1, timezone).slice(lastIndex);
    const organizationId = season.organizationId;
    const [firstWeek] = await tx
      .insert(weeks)
      .values(bounds.map((b) => ({ organizationId, divisionId, index: b.index, startsAt: b.startsAt, endsAt: b.endsAt, kind: "playoff" as const })))
      .returning();
    await insertPlayoffRound(tx, firstWeek!, 1, first.value);
    return { weeks: bounds.length, matches: first.value.length };
  });
}

/**
 * À appeler après chaque validation ou forfait d'un match de playoffs : crée le tour suivant quand le tour
 * courant est complet. Idempotent. Renvoie le nombre de matchs créés.
 */
export async function advancePlayoffs(db: Db, divisionId: string): Promise<number> {
  return db.transaction(async (tx) => {
    const ms = await tx
      .select()
      .from(matches)
      .where(and(eq(matches.divisionId, divisionId), eq(matches.kind, "playoff")))
      .orderBy(asc(matches.playoffRound), asc(matches.playoffPosition));
    const round = ms.at(-1)?.playoffRound;
    if (round == null) return 0;
    const current = ms.filter((m) => m.playoffRound === round);
    const byId = await scores(tx, current);
    const next = nextPlayoffRound(current.map((m) => ({ home: m.teamAId, away: m.teamBId, winner: byId.get(m.id)?.winner ?? null })));
    if (!next?.length) return 0;

    const week = (await divisionWeeks(tx, divisionId)).filter((w) => w.kind === "playoff")[round]!;
    await insertPlayoffRound(tx, week, round + 1, next);
    return next.length;
  });
}
