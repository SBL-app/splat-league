import { meetsRosterMinimum } from "@splat-league/core";
import { and, eq, inArray, isNull, lt, sql } from "drizzle-orm";
import type { Db } from "../client";
import { divisions, rosterEntries, seasonTeams, seasons, teams, weeks } from "../schema";
import { ScheduleExistsError, SeasonNotEditableError } from "./season";

export class SeasonNotFoundError extends Error {
  constructor(seasonId: string) {
    super(`Season ${seasonId} not found`);
    this.name = "SeasonNotFoundError";
  }
}

/** Une équipe ou une division n'appartient pas à la saison visée. */
export class DivisionMismatchError extends Error {
  constructor(readonly kind: "seasonTeam" | "division", readonly id: string, seasonId: string) {
    super(`${kind} ${id} does not belong to season ${seasonId}`);
    this.name = "DivisionMismatchError";
  }
}

export class RosterTooSmallError extends Error {
  constructor(readonly seasonTeamId: string, readonly rosterSize: number) {
    super(`Season team ${seasonTeamId} has ${rosterSize} active player(s), cannot be placed`);
    this.name = "RosterTooSmallError";
  }
}

export type PlacementRow = {
  seasonTeamId: string;
  teamName: string;
  rosterSize: number;
  previousDivision: { seasonName: string; divisionName: string; rank: number } | null;
};

export type PlacementBoard = {
  season: typeof seasons.$inferSelect;
  divisions: { id: string; name: string; rank: number; hasSchedule: boolean; teams: PlacementRow[] }[];
  unplaced: PlacementRow[];
};

export async function placementBoard(db: Db, seasonId: string): Promise<PlacementBoard> {
  const [season] = await db.select().from(seasons).where(eq(seasons.id, seasonId));
  if (!season) throw new SeasonNotFoundError(seasonId);

  const divs = await db
    .select()
    .from(divisions)
    .where(and(eq(divisions.seasonId, seasonId), eq(divisions.organizationId, season.organizationId)))
    .orderBy(divisions.rank);
  const scheduled = new Set(
    (
      await db
        .selectDistinct({ divisionId: weeks.divisionId })
        .from(weeks)
        .where(inArray(weeks.divisionId, divs.map((d) => d.id).concat("00000000-0000-0000-0000-000000000000")))
    ).map((w) => w.divisionId),
  );

  const sts = await db
    .select({ id: seasonTeams.id, teamId: seasonTeams.teamId, divisionId: seasonTeams.divisionId, teamName: teams.name })
    .from(seasonTeams)
    .innerJoin(teams, eq(teams.id, seasonTeams.teamId))
    .where(and(eq(seasonTeams.seasonId, seasonId), eq(seasonTeams.organizationId, season.organizationId)))
    .orderBy(teams.name);

  const sizes = await db
    .select({ seasonTeamId: rosterEntries.seasonTeamId, n: sql<number>`count(*)::int` })
    .from(rosterEntries)
    .where(and(eq(rosterEntries.seasonId, seasonId), isNull(rosterEntries.leftAt)))
    .groupBy(rosterEntries.seasonTeamId);
  const sizeById = new Map(sizes.map((s) => [s.seasonTeamId, s.n]));

  // Saison précédente la plus récente où l'équipe était placée.
  const prevRows = await db
    .select({
      teamId: seasonTeams.teamId,
      seasonName: seasons.name,
      firstMonday: seasons.firstMonday,
      divisionName: divisions.name,
      rank: divisions.rank,
    })
    .from(seasonTeams)
    .innerJoin(seasons, eq(seasons.id, seasonTeams.seasonId))
    .innerJoin(divisions, eq(divisions.id, seasonTeams.divisionId))
    .where(
      and(
        eq(seasonTeams.organizationId, season.organizationId),
        lt(seasons.firstMonday, season.firstMonday),
        inArray(seasonTeams.teamId, sts.map((s) => s.teamId).concat("00000000-0000-0000-0000-000000000000")),
      ),
    )
    .orderBy(sql`${seasons.firstMonday} desc`);
  const prevByTeam = new Map<string, PlacementRow["previousDivision"]>();
  for (const p of prevRows) {
    if (!prevByTeam.has(p.teamId)) {
      prevByTeam.set(p.teamId, { seasonName: p.seasonName, divisionName: p.divisionName, rank: p.rank });
    }
  }

  const toRow = (s: (typeof sts)[number]): PlacementRow => ({
    seasonTeamId: s.id,
    teamName: s.teamName,
    rosterSize: sizeById.get(s.id) ?? 0,
    previousDivision: prevByTeam.get(s.teamId) ?? null,
  });

  return {
    season,
    divisions: divs.map((d) => ({
      id: d.id,
      name: d.name,
      rank: d.rank,
      hasSchedule: scheduled.has(d.id),
      teams: sts.filter((s) => s.divisionId === d.id).map(toRow),
    })),
    unplaced: sts.filter((s) => s.divisionId === null).map(toRow),
  };
}

/** Seule écriture de `season_teams.division_id`. Tout ou rien. */
export async function assignSeasonTeams(
  db: Db,
  input: { seasonId: string; assignments: { seasonTeamId: string; divisionId: string | null }[] },
): Promise<void> {
  const { seasonId, assignments } = input;
  await db.transaction(async (tx) => {
    const [season] = await tx.select().from(seasons).where(eq(seasons.id, seasonId));
    if (!season) throw new SeasonNotFoundError(seasonId);
    if (season.status !== "registration" && season.status !== "running") {
      throw new SeasonNotEditableError(season.status);
    }
    const orgId = season.organizationId;

    const stRows = await tx
      .select({ id: seasonTeams.id, divisionId: seasonTeams.divisionId })
      .from(seasonTeams)
      .where(and(eq(seasonTeams.seasonId, seasonId), eq(seasonTeams.organizationId, orgId)));
    const currentById = new Map(stRows.map((r) => [r.id, r.divisionId]));
    const divRows = await tx
      .select({ id: divisions.id })
      .from(divisions)
      .where(and(eq(divisions.seasonId, seasonId), eq(divisions.organizationId, orgId)));
    const divIds = new Set(divRows.map((d) => d.id));

    for (const a of assignments) {
      if (!currentById.has(a.seasonTeamId)) throw new DivisionMismatchError("seasonTeam", a.seasonTeamId, seasonId);
      if (a.divisionId !== null && !divIds.has(a.divisionId)) {
        throw new DivisionMismatchError("division", a.divisionId, seasonId);
      }
    }

    // Dernière affectation gagnante par équipe.
    const finalByTeam = new Map(assignments.map((a) => [a.seasonTeamId, a.divisionId]));
    const changes = [...finalByTeam].filter(([id, to]) => currentById.get(id) !== to);

    const touched = new Set<string>();
    for (const [id, to] of changes) {
      const from = currentById.get(id);
      if (from) touched.add(from);
      if (to) touched.add(to);
    }
    if (touched.size > 0) {
      const [withWeeks] = await tx
        .select({ divisionId: weeks.divisionId })
        .from(weeks)
        .where(inArray(weeks.divisionId, [...touched]))
        .limit(1);
      if (withWeeks) throw new ScheduleExistsError(withWeeks.divisionId);
    }

    const placed = changes.filter(([, to]) => to !== null).map(([id]) => id);
    if (placed.length > 0) {
      const sizes = await tx
        .select({ seasonTeamId: rosterEntries.seasonTeamId, n: sql<number>`count(*)::int` })
        .from(rosterEntries)
        .where(and(inArray(rosterEntries.seasonTeamId, placed), isNull(rosterEntries.leftAt)))
        .groupBy(rosterEntries.seasonTeamId);
      const sizeById = new Map(sizes.map((s) => [s.seasonTeamId, s.n]));
      for (const id of placed) {
        const size = sizeById.get(id) ?? 0;
        if (!meetsRosterMinimum(size)) throw new RosterTooSmallError(id, size);
      }
    }

    for (const [id, to] of changes) {
      await tx.update(seasonTeams).set({ divisionId: to }).where(eq(seasonTeams.id, id));
    }
  });
}
