import { and, asc, eq, ilike, inArray, ne, sql } from "drizzle-orm";
import type { Db } from "../client";
import {
  divisionStaff, divisions, leagues, matches, organizations, seasonTeams, seasons, users, weeks,
} from "../schema";
import { DivisionNotFoundError, ScheduleExistsError, SeasonNotEditableError } from "./season";

type Row<T extends { $inferSelect: unknown }> = T["$inferSelect"];
type SeasonStatus = Row<typeof seasons>["status"];

function err(name: string, message: string) {
  return class extends Error {
    constructor(detail?: string) {
      super(detail ? `${message}: ${detail}` : message);
      this.name = name;
    }
  };
}

export class OrganizationNotFoundError extends err("OrganizationNotFoundError", "Organization not found") {}
export class LeagueNotFoundError extends err("LeagueNotFoundError", "League not found") {}
export class SeasonNotFoundError extends err("SeasonNotFoundError", "Season not found") {}
export class InvalidTimezoneError extends err("InvalidTimezoneError", "Unknown timezone") {}
export class TimezoneLockedError extends err("TimezoneLockedError", "Timezone locked by a running/registration season") {}
export class InvalidSettingError extends err("InvalidSettingError", "Invalid setting") {}
export class NotAMondayError extends err("NotAMondayError", "firstMonday must be a Monday") {}
export class InvalidTransitionError extends err("InvalidTransitionError", "Season status transition not allowed") {}
export class SeasonNotReadyError extends Error {
  constructor(readonly missing: string[]) {
    super(`Season not ready: ${missing.join("; ")}`);
    this.name = "SeasonNotReadyError";
  }
}
export class RankTakenError extends err("RankTakenError", "Division rank already taken") {}
export class InvalidRankError extends err("InvalidRankError", "Rank must be an integer >= 1") {}
export class DivisionNotEmptyError extends err("DivisionNotEmptyError", "Division has a schedule or placed teams") {}
export class ScheduleStartedError extends err("ScheduleStartedError", "A match already left 'unscheduled'") {}
export class UserNotFoundError extends err("UserNotFoundError", "User not found") {}

const SNOWFLAKE = /^\d+$/;

export interface OrganizationSettingsPatch {
  name?: string;
  timezone?: string;
  pickbanTimeoutSec?: number;
  adminRoleId?: string | null;
  staffRoleId?: string | null;
  staffChannelId?: string | null;
}

export async function organizationSettings(db: Db, organizationId: string) {
  const [row] = await db.select().from(organizations).where(eq(organizations.id, organizationId));
  if (!row) throw new OrganizationNotFoundError(organizationId);
  return row;
}

export async function updateOrganizationSettings(db: Db, organizationId: string, patch: OrganizationSettingsPatch) {
  const set: Partial<typeof organizations.$inferInsert> = {};
  if (patch.name !== undefined) {
    if (patch.name.trim() === "") throw new InvalidSettingError("name");
    set.name = patch.name;
  }
  if (patch.pickbanTimeoutSec !== undefined) {
    const v = patch.pickbanTimeoutSec;
    if (!Number.isInteger(v) || v < 30 || v > 600) throw new InvalidSettingError("pickbanTimeoutSec must be 30..600");
    set.pickbanTimeoutSec = v;
  }
  for (const key of ["adminRoleId", "staffRoleId", "staffChannelId"] as const) {
    const v = patch[key];
    if (v === undefined) continue;
    if (v !== null && !SNOWFLAKE.test(v)) throw new InvalidSettingError(`${key} must be digits or null`);
    set[key] = v;
  }
  if (patch.timezone !== undefined) {
    try {
      new Intl.DateTimeFormat("en", { timeZone: patch.timezone });
    } catch {
      throw new InvalidTimezoneError(patch.timezone);
    }
    set.timezone = patch.timezone;
  }
  return db.transaction(async (tx) => {
    const [current] = await tx.select().from(organizations).where(eq(organizations.id, organizationId));
    if (!current) throw new OrganizationNotFoundError(organizationId);
    if (set.timezone !== undefined && set.timezone !== current.timezone) {
      const locked = await tx
        .select({ id: seasons.id })
        .from(seasons)
        .where(and(eq(seasons.organizationId, organizationId), inArray(seasons.status, ["registration", "running"])))
        .limit(1);
      if (locked.length > 0) throw new TimezoneLockedError();
    }
    if (Object.keys(set).length === 0) return current;
    const [row] = await tx.update(organizations).set(set).where(eq(organizations.id, organizationId)).returning();
    return row!;
  });
}

export async function listLeagues(db: Db, organizationId: string) {
  return db.select().from(leagues).where(eq(leagues.organizationId, organizationId)).orderBy(asc(leagues.createdAt), asc(leagues.name));
}

export async function createLeague(db: Db, input: { organizationId: string; name: string }) {
  if (input.name.trim() === "") throw new InvalidSettingError("name");
  const [row] = await db.insert(leagues).values({ organizationId: input.organizationId, name: input.name }).returning();
  return row!;
}

function assertMonday(date: string) {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(date);
  const d = m ? new Date(Date.UTC(+m[1]!, +m[2]! - 1, +m[3]!)) : null;
  if (!m || !d || d.toISOString().slice(0, 10) !== date || d.getUTCDay() !== 1) throw new NotAMondayError(date);
}

function assertCatchup(n: number) {
  if (n !== 1 && n !== 2) throw new InvalidSettingError("catchupWeeks must be 1 or 2");
}

export async function createSeason(
  db: Db,
  input: { leagueId: string; name: string; firstMonday: string; catchupWeeks: number },
) {
  assertMonday(input.firstMonday);
  assertCatchup(input.catchupWeeks);
  if (input.name.trim() === "") throw new InvalidSettingError("name");
  const [league] = await db.select().from(leagues).where(eq(leagues.id, input.leagueId));
  if (!league) throw new LeagueNotFoundError(input.leagueId);
  const [row] = await db
    .insert(seasons)
    .values({
      organizationId: league.organizationId,
      leagueId: league.id,
      name: input.name,
      firstMonday: input.firstMonday,
      catchupWeeks: input.catchupWeeks,
      status: "draft",
    })
    .returning();
  return row!;
}

async function seasonHasSchedule(db: Pick<Db, "select">, seasonId: string) {
  const rows = await db
    .select({ id: weeks.id })
    .from(weeks)
    .innerJoin(divisions, eq(divisions.id, weeks.divisionId))
    .where(eq(divisions.seasonId, seasonId))
    .limit(1);
  return rows.length > 0;
}

export async function updateSeason(
  db: Db,
  seasonId: string,
  patch: { name?: string; firstMonday?: string; catchupWeeks?: number },
) {
  const set: Partial<typeof seasons.$inferInsert> = {};
  if (patch.name !== undefined) {
    if (patch.name.trim() === "") throw new InvalidSettingError("name");
    set.name = patch.name;
  }
  if (patch.firstMonday !== undefined) {
    assertMonday(patch.firstMonday);
    set.firstMonday = patch.firstMonday;
  }
  if (patch.catchupWeeks !== undefined) {
    assertCatchup(patch.catchupWeeks);
    set.catchupWeeks = patch.catchupWeeks;
  }
  return db.transaction(async (tx) => {
    const [season] = await tx.select().from(seasons).where(eq(seasons.id, seasonId));
    if (!season) throw new SeasonNotFoundError(seasonId);
    if (
      (set.firstMonday !== undefined || set.catchupWeeks !== undefined) &&
      (await seasonHasSchedule(tx, seasonId))
    ) {
      throw new ScheduleExistsError(seasonId);
    }
    if (Object.keys(set).length === 0) return season;
    const [row] = await tx.update(seasons).set(set).where(eq(seasons.id, seasonId)).returning();
    return row!;
  });
}

const ALLOWED: ReadonlyArray<readonly [SeasonStatus, SeasonStatus]> = [
  ["draft", "registration"],
  ["registration", "draft"],
  ["registration", "running"],
];

export async function setSeasonStatus(db: Db, seasonId: string, to: SeasonStatus) {
  return db.transaction(async (tx) => {
    const [season] = await tx.select().from(seasons).where(eq(seasons.id, seasonId));
    if (!season) throw new SeasonNotFoundError(seasonId);
    if (!ALLOWED.some(([f, t]) => f === season.status && t === to)) {
      throw new InvalidTransitionError(`${season.status} -> ${to}`);
    }
    if (to === "running") {
      const divs = await tx.select().from(divisions).where(eq(divisions.seasonId, seasonId));
      const missing: string[] = [];
      if (divs.length === 0) missing.push("no division");
      for (const d of divs) {
        const [{ n: nWeeks } = { n: 0 }] = await tx
          .select({ n: sql<number>`count(*)::int` })
          .from(weeks)
          .where(eq(weeks.divisionId, d.id));
        const [{ n: nTeams } = { n: 0 }] = await tx
          .select({ n: sql<number>`count(*)::int` })
          .from(seasonTeams)
          .where(eq(seasonTeams.divisionId, d.id));
        if (nWeeks === 0) missing.push(`division "${d.name}" has no schedule`);
        if (nTeams < 2) missing.push(`division "${d.name}" has ${nTeams} team(s), at least 2 required`);
      }
      if (missing.length > 0) throw new SeasonNotReadyError(missing);
    }
    const [row] = await tx.update(seasons).set({ status: to }).where(eq(seasons.id, seasonId)).returning();
    return row!;
  });
}

export async function seasonAdminOverview(db: Db, seasonId: string) {
  const [head] = await db
    .select({ season: seasons, league: leagues })
    .from(seasons)
    .innerJoin(leagues, eq(leagues.id, seasons.leagueId))
    .where(eq(seasons.id, seasonId));
  if (!head) throw new SeasonNotFoundError(seasonId);
  const divs = await db.select().from(divisions).where(eq(divisions.seasonId, seasonId)).orderBy(asc(divisions.rank));
  const teamCounts = await db
    .select({ divisionId: seasonTeams.divisionId, n: sql<number>`count(*)::int` })
    .from(seasonTeams)
    .where(eq(seasonTeams.seasonId, seasonId))
    .groupBy(seasonTeams.divisionId);
  const weekCounts = await db
    .select({ divisionId: weeks.divisionId, n: sql<number>`count(*)::int` })
    .from(weeks)
    .innerJoin(divisions, eq(divisions.id, weeks.divisionId))
    .where(eq(divisions.seasonId, seasonId))
    .groupBy(weeks.divisionId);
  const matchCounts = await db
    .select({ divisionId: matches.divisionId, status: matches.status, n: sql<number>`count(*)::int` })
    .from(matches)
    .innerJoin(divisions, eq(divisions.id, matches.divisionId))
    .where(eq(divisions.seasonId, seasonId))
    .groupBy(matches.divisionId, matches.status);
  const teamsBy = new Map(teamCounts.map((r) => [r.divisionId, r.n]));
  const weeksBy = new Map(weekCounts.map((r) => [r.divisionId, r.n]));
  return {
    season: head.season,
    league: head.league,
    divisions: divs.map((d) => ({
      division: d,
      teamCount: teamsBy.get(d.id) ?? 0,
      hasSchedule: (weeksBy.get(d.id) ?? 0) > 0,
      matchesByStatus: Object.fromEntries(
        matchCounts.filter((m) => m.divisionId === d.id).map((m) => [m.status, m.n]),
      ) as Partial<Record<Row<typeof matches>["status"], number>>,
    })),
    unplacedTeamCount: teamsBy.get(null) ?? 0,
  };
}

function assertRank(rank: number) {
  if (!Number.isInteger(rank) || rank < 1) throw new InvalidRankError(String(rank));
}

export async function createDivision(db: Db, input: { seasonId: string; name: string; rank: number }) {
  assertRank(input.rank);
  if (input.name.trim() === "") throw new InvalidSettingError("name");
  return db.transaction(async (tx) => {
    const [season] = await tx.select().from(seasons).where(eq(seasons.id, input.seasonId));
    if (!season) throw new SeasonNotFoundError(input.seasonId);
    if (season.status !== "draft" && season.status !== "registration") throw new SeasonNotEditableError(season.status);
    const taken = await tx
      .select({ id: divisions.id })
      .from(divisions)
      .where(and(eq(divisions.seasonId, season.id), eq(divisions.rank, input.rank)));
    if (taken.length > 0) throw new RankTakenError(String(input.rank));
    const [row] = await tx
      .insert(divisions)
      .values({ organizationId: season.organizationId, seasonId: season.id, name: input.name, rank: input.rank })
      .returning();
    return row!;
  });
}

export async function updateDivision(db: Db, divisionId: string, patch: { name?: string; rank?: number }) {
  if (patch.rank !== undefined) assertRank(patch.rank);
  if (patch.name !== undefined && patch.name.trim() === "") throw new InvalidSettingError("name");
  return db.transaction(async (tx) => {
    const [row] = await tx
      .select({ division: divisions, status: seasons.status })
      .from(divisions)
      .innerJoin(seasons, eq(seasons.id, divisions.seasonId))
      .where(eq(divisions.id, divisionId));
    if (!row) throw new DivisionNotFoundError(divisionId);
    const set: Partial<typeof divisions.$inferInsert> = {};
    if (patch.name !== undefined) set.name = patch.name;
    if (patch.rank !== undefined && patch.rank !== row.division.rank) {
      if (row.status !== "draft" && row.status !== "registration") throw new SeasonNotEditableError(row.status);
      const taken = await tx
        .select({ id: divisions.id })
        .from(divisions)
        .where(and(eq(divisions.seasonId, row.division.seasonId), eq(divisions.rank, patch.rank), ne(divisions.id, divisionId)));
      if (taken.length > 0) throw new RankTakenError(String(patch.rank));
      set.rank = patch.rank;
    }
    if (Object.keys(set).length === 0) return row.division;
    const [updated] = await tx.update(divisions).set(set).where(eq(divisions.id, divisionId)).returning();
    return updated!;
  });
}

export async function deleteDivision(db: Db, divisionId: string): Promise<void> {
  await db.transaction(async (tx) => {
    const [div] = await tx.select({ id: divisions.id }).from(divisions).where(eq(divisions.id, divisionId));
    if (!div) throw new DivisionNotFoundError(divisionId);
    const w = await tx.select({ id: weeks.id }).from(weeks).where(eq(weeks.divisionId, divisionId)).limit(1);
    const t = await tx.select({ id: seasonTeams.id }).from(seasonTeams).where(eq(seasonTeams.divisionId, divisionId)).limit(1);
    if (w.length > 0 || t.length > 0) throw new DivisionNotEmptyError(divisionId);
    await tx.delete(divisions).where(eq(divisions.id, divisionId));
  });
}

export async function clearDivisionSchedule(db: Db, divisionId: string): Promise<{ weeks: number; matches: number }> {
  return db.transaction(async (tx) => {
    const [row] = await tx
      .select({ status: seasons.status })
      .from(divisions)
      .innerJoin(seasons, eq(seasons.id, divisions.seasonId))
      .where(eq(divisions.id, divisionId));
    if (!row) throw new DivisionNotFoundError(divisionId);
    if (row.status !== "draft" && row.status !== "registration") throw new SeasonNotEditableError(row.status);
    const started = await tx
      .select({ id: matches.id })
      .from(matches)
      .where(and(eq(matches.divisionId, divisionId), ne(matches.status, "unscheduled")))
      .limit(1);
    if (started.length > 0) throw new ScheduleStartedError(divisionId);
    const delMatches = await tx.delete(matches).where(eq(matches.divisionId, divisionId)).returning({ id: matches.id });
    const delWeeks = await tx.delete(weeks).where(eq(weeks.divisionId, divisionId)).returning({ id: weeks.id });
    return { weeks: delWeeks.length, matches: delMatches.length };
  });
}

export async function setDivisionStaff(db: Db, divisionId: string, userIds: string[]): Promise<void> {
  const ids = [...new Set(userIds)];
  await db.transaction(async (tx) => {
    const [div] = await tx.select().from(divisions).where(eq(divisions.id, divisionId));
    if (!div) throw new DivisionNotFoundError(divisionId);
    if (ids.length > 0) {
      const found = await tx.select({ id: users.id }).from(users).where(inArray(users.id, ids));
      const known = new Set(found.map((u) => u.id));
      const unknown = ids.filter((i) => !known.has(i));
      if (unknown.length > 0) throw new UserNotFoundError(unknown.join(", "));
    }
    await tx.delete(divisionStaff).where(eq(divisionStaff.divisionId, divisionId));
    if (ids.length > 0) {
      await tx.insert(divisionStaff).values(ids.map((userId) => ({ organizationId: div.organizationId, divisionId, userId })));
    }
  });
}

/** Nommée `listDivisionStaff` : `divisionStaff` est déjà la table Drizzle exportée par `@splat-league/db`. */
export async function listDivisionStaff(db: Db, divisionId: string) {
  return db
    .select({ userId: users.id, discordId: users.discordId, discordUsername: users.discordUsername })
    .from(divisionStaff)
    .innerJoin(users, eq(users.id, divisionStaff.userId))
    .where(eq(divisionStaff.divisionId, divisionId))
    .orderBy(asc(users.discordUsername));
}

/**
 * Limite v1 : `users` n'a pas d'`organization_id` ; l'organisation étant unique en v1,
 * la recherche porte sur toute la table. `organizationId` est accepté pour la signature
 * et devra filtrer quand le multi-organisation arrivera.
 */
export async function searchUsers(db: Db, _organizationId: string, query: string, limit = 20) {
  const escaped = query.replace(/[\\%_]/g, (c) => `\\${c}`);
  return db
    .select({ userId: users.id, discordId: users.discordId, discordUsername: users.discordUsername })
    .from(users)
    .where(ilike(users.discordUsername, `%${escaped}%`))
    .orderBy(asc(users.discordUsername))
    .limit(limit);
}
