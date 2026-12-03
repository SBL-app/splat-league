import { buildSeasonWeeks, generateRoundRobin } from "@splat-league/core";
import { eq } from "drizzle-orm";
import type { Db } from "../client";
import { divisions, matches, organizations, seasonTeams, seasons, weeks } from "../schema";

export class ScheduleExistsError extends Error {
  constructor(divisionId: string) {
    super(`Division ${divisionId} already has a schedule`);
    this.name = "ScheduleExistsError";
  }
}

export class SeasonNotEditableError extends Error {
  constructor(status: string) {
    super(`Season status "${status}" does not allow schedule generation`);
    this.name = "SeasonNotEditableError";
  }
}

export class DivisionNotFoundError extends Error {
  constructor(divisionId: string) {
    super(`Division ${divisionId} not found`);
    this.name = "DivisionNotFoundError";
  }
}

export class NotEnoughTeamsError extends Error {
  constructor(divisionId: string, count: number) {
    super(`Division ${divisionId} has ${count} team(s), at least 2 required`);
    this.name = "NotEnoughTeamsError";
  }
}

/** Crée semaines (rondes + rattrapage) et matchs d'une division, en une transaction. */
export async function generateDivisionSchedule(
  db: Db,
  divisionId: string,
): Promise<{ weeks: number; matches: number }> {
  return db.transaction(async (tx) => {
    const [row] = await tx
      .select({ season: seasons, timezone: organizations.timezone })
      .from(divisions)
      .innerJoin(seasons, eq(seasons.id, divisions.seasonId))
      .innerJoin(organizations, eq(organizations.id, seasons.organizationId))
      .where(eq(divisions.id, divisionId));
    if (!row) throw new DivisionNotFoundError(divisionId);
    const { season, timezone } = row;

    if (season.status !== "draft" && season.status !== "registration") {
      throw new SeasonNotEditableError(season.status);
    }
    const existing = await tx.select({ id: weeks.id }).from(weeks).where(eq(weeks.divisionId, divisionId)).limit(1);
    if (existing.length > 0) throw new ScheduleExistsError(divisionId);

    const teamRows = await tx
      .select({ id: seasonTeams.id })
      .from(seasonTeams)
      .where(eq(seasonTeams.divisionId, divisionId));
    if (teamRows.length < 2) throw new NotEnoughTeamsError(divisionId, teamRows.length);
    const rounds = generateRoundRobin(teamRows.map((t) => t.id));

    const bounds = buildSeasonWeeks(season.firstMonday, rounds.length, season.catchupWeeks as 1 | 2, timezone);
    const organizationId = season.organizationId;
    const inserted = await tx
      .insert(weeks)
      .values(
        bounds.map((b) => ({
          organizationId,
          divisionId,
          index: b.index,
          startsAt: b.startsAt,
          endsAt: b.endsAt,
          kind: b.isCatchup ? ("catchup" as const) : ("regular" as const),
        })),
      )
      .returning({ id: weeks.id, index: weeks.index });
    const weekIdByIndex = new Map(inserted.map((w) => [w.index, w.id]));

    const matchRows = rounds.flatMap((round, i) =>
      round.pairings.map((p) => {
        const weekId = weekIdByIndex.get(i + 1)!;
        return { organizationId, divisionId, weekId, originalWeekId: weekId, teamAId: p.home, teamBId: p.away };
      }),
    );
    await tx.insert(matches).values(matchRows);
    return { weeks: bounds.length, matches: matchRows.length };
  });
}
