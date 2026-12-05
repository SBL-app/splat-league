import { ROSTER_MAX, buildSeasonWeeks, type RosterPhase } from "@splat-league/core";
import { and, desc, eq, inArray, isNull, lte, min, sql } from "drizzle-orm";
import type { Db } from "../client";
import {
  inGameNames, organizations, rosterEntries, seasonTeams, seasons, teams, users, divisions, weeks,
} from "../schema";
import { NotCaptainError, assertCaptain } from "./captain";

export class RegistrationClosedError extends Error {
  constructor(seasonId: string) {
    super(`Registrations are closed for season ${seasonId}`);
    this.name = "RegistrationClosedError";
  }
}
export class TeamNameTakenError extends Error {
  constructor(name: string) {
    super(`Team name "${name}" is already taken`);
    this.name = "TeamNameTakenError";
  }
}
export class InvalidTeamNameError extends Error {
  constructor(name: string) {
    super(`Team name "${name}" must be 2 to 32 characters`);
    this.name = "InvalidTeamNameError";
  }
}
export class MissingInGameNameError extends Error {
  constructor(userId: string) {
    super(`User ${userId} has no current in-game name`);
    this.name = "MissingInGameNameError";
  }
}
export class AlreadyInTeamError extends Error {
  constructor(userId: string, seasonId: string) {
    super(`User ${userId} is already in a team for season ${seasonId}`);
    this.name = "AlreadyInTeamError";
  }
}
export class AlreadyRegisteredError extends Error {
  constructor(teamId: string, seasonId: string) {
    super(`Team ${teamId} is already registered for season ${seasonId}`);
    this.name = "AlreadyRegisteredError";
  }
}
export class NotAMemberError extends Error {
  constructor(userId: string, seasonTeamId: string) {
    super(`User ${userId} is not an active member of season team ${seasonTeamId}`);
    this.name = "NotAMemberError";
  }
}
export class LastCaptainError extends Error {
  constructor(seasonTeamId: string) {
    super(`Cannot remove the last captain of season team ${seasonTeamId}`);
    this.name = "LastCaptainError";
  }
}
export class SeasonNotFoundError extends Error {
  constructor(seasonId: string) {
    super(`Season ${seasonId} not found`);
    this.name = "SeasonNotFoundError";
  }
}
export class TeamNotFoundError extends Error {
  constructor(id: string) {
    super(`Team ${id} not found`);
    this.name = "TeamNotFoundError";
  }
}

const NAME_MIN = 2;
const NAME_MAX = 32;

/** Phase de roster d'une saison ; "closed" hors inscription/en cours. Pure. */
export function rosterPhase(
  season: { status: "draft" | "registration" | "running" | "finished" },
  firstWeekStartsAt: Date,
  now: Date,
): RosterPhase | "closed" {
  switch (season.status) {
    case "registration":
      return "building";
    case "running":
      return now.getTime() < firstWeekStartsAt.getTime() ? "locked" : "in_season";
    default:
      return "closed";
  }
}

async function firstWeekStartsAt(
  db: Db,
  season: { id: string; firstMonday: string },
  timezone: string,
): Promise<Date> {
  const [row] = await db
    .select({ at: min(weeks.startsAt) })
    .from(weeks)
    .innerJoin(divisions, eq(divisions.id, weeks.divisionId))
    .where(and(eq(divisions.seasonId, season.id), eq(weeks.index, 1)));
  return row?.at ?? buildSeasonWeeks(season.firstMonday, 1, 1, timezone)[0]!.startsAt;
}

export async function seasonRosterPhase(db: Db, seasonId: string, now: Date): Promise<RosterPhase | "closed"> {
  const [row] = await db
    .select({ season: seasons, timezone: organizations.timezone })
    .from(seasons)
    .innerJoin(organizations, eq(organizations.id, seasons.organizationId))
    .where(eq(seasons.id, seasonId));
  if (!row) throw new SeasonNotFoundError(seasonId);
  return rosterPhase(row.season, await firstWeekStartsAt(db, row.season, row.timezone), now);
}

async function loadSeason(db: Db, seasonId: string) {
  const [row] = await db.select().from(seasons).where(eq(seasons.id, seasonId));
  if (!row) throw new SeasonNotFoundError(seasonId);
  return row;
}

/** Userids ayant un pseudo en jeu courant (valid_from ≤ now). */
async function usersWithInGameName(db: Db, userIds: string[], now: Date): Promise<Set<string>> {
  if (userIds.length === 0) return new Set();
  const rows = await db
    .selectDistinct({ userId: inGameNames.userId })
    .from(inGameNames)
    .where(and(inArray(inGameNames.userId, userIds), lte(inGameNames.validFrom, now)));
  return new Set(rows.map((r) => r.userId));
}

async function activeSeasonTeamOf(db: Db, seasonId: string, userId: string): Promise<string | null> {
  const [row] = await db
    .select({ seasonTeamId: rosterEntries.seasonTeamId })
    .from(rosterEntries)
    .where(and(eq(rosterEntries.seasonId, seasonId), eq(rosterEntries.userId, userId), isNull(rosterEntries.leftAt)));
  return row?.seasonTeamId ?? null;
}

function cleanName(raw: string): string {
  const name = raw.trim();
  if (name.length < NAME_MIN || name.length > NAME_MAX) throw new InvalidTeamNameError(name);
  return name;
}

export async function createTeamForSeason(
  db: Db,
  input: { seasonId: string; name: string; captainUserId: string; now: Date },
): Promise<{ teamId: string; seasonTeamId: string }> {
  const name = cleanName(input.name);
  return db.transaction(async (tx) => {
    const season = await loadSeason(tx, input.seasonId);
    if ((await seasonRosterPhase(tx, season.id, input.now)) !== "building") {
      throw new RegistrationClosedError(season.id);
    }
    const taken = await tx
      .select({ id: teams.id })
      .from(teams)
      .where(and(eq(teams.organizationId, season.organizationId), sql`lower(${teams.name}) = lower(${name})`))
      .limit(1);
    if (taken.length > 0) throw new TeamNameTakenError(name);
    if ((await usersWithInGameName(tx, [input.captainUserId], input.now)).size === 0) {
      throw new MissingInGameNameError(input.captainUserId);
    }
    if (await activeSeasonTeamOf(tx, season.id, input.captainUserId)) {
      throw new AlreadyInTeamError(input.captainUserId, season.id);
    }
    const orgId = season.organizationId;
    const [team] = await tx.insert(teams).values({ organizationId: orgId, name }).returning({ id: teams.id });
    const [st] = await tx
      .insert(seasonTeams)
      .values({ organizationId: orgId, seasonId: season.id, teamId: team!.id })
      .returning({ id: seasonTeams.id });
    await tx.insert(rosterEntries).values({
      organizationId: orgId,
      seasonId: season.id,
      seasonTeamId: st!.id,
      userId: input.captainUserId,
      isCaptain: true,
      joinedAt: input.now,
    });
    return { teamId: team!.id, seasonTeamId: st!.id };
  });
}

export type SkipReason = "NO_IN_GAME_NAME" | "ALREADY_IN_TEAM" | "ROSTER_FULL";

async function lastSeasonTeamId(db: Db, teamId: string): Promise<string | null> {
  const [row] = await db
    .select({ id: seasonTeams.id })
    .from(seasonTeams)
    .innerJoin(seasons, eq(seasons.id, seasonTeams.seasonId))
    .where(eq(seasonTeams.teamId, teamId))
    .orderBy(desc(seasons.firstMonday), desc(seasonTeams.createdAt))
    .limit(1);
  return row?.id ?? null;
}

export async function registerTeamForSeason(
  db: Db,
  input: { teamId: string; seasonId: string; byUserId: string; copyPreviousRoster: boolean; now: Date },
): Promise<{ seasonTeamId: string; skipped: { userId: string; reason: SkipReason }[] }> {
  return db.transaction(async (tx) => {
    const season = await loadSeason(tx, input.seasonId);
    const [team] = await tx.select().from(teams).where(eq(teams.id, input.teamId));
    if (!team || team.organizationId !== season.organizationId) throw new TeamNotFoundError(input.teamId);
    if ((await seasonRosterPhase(tx, season.id, input.now)) !== "building") {
      throw new RegistrationClosedError(season.id);
    }
    const lastId = await lastSeasonTeamId(tx, team.id);
    if (!lastId) throw new NotCaptainError(input.byUserId, input.teamId);
    await assertCaptain(tx, input.byUserId, lastId);

    const [already] = await tx
      .select({ id: seasonTeams.id })
      .from(seasonTeams)
      .where(and(eq(seasonTeams.seasonId, season.id), eq(seasonTeams.teamId, team.id)));
    if (already) throw new AlreadyRegisteredError(team.id, season.id);

    if ((await usersWithInGameName(tx, [input.byUserId], input.now)).size === 0) {
      throw new MissingInGameNameError(input.byUserId);
    }
    if (await activeSeasonTeamOf(tx, season.id, input.byUserId)) {
      throw new AlreadyInTeamError(input.byUserId, season.id);
    }

    const orgId = season.organizationId;
    const [st] = await tx
      .insert(seasonTeams)
      .values({ organizationId: orgId, seasonId: season.id, teamId: team.id })
      .returning({ id: seasonTeams.id });
    const seasonTeamId = st!.id;
    const insertEntry = (userId: string, isCaptain: boolean) =>
      tx.insert(rosterEntries).values({
        organizationId: orgId, seasonId: season.id, seasonTeamId, userId, isCaptain, joinedAt: input.now,
      });
    await insertEntry(input.byUserId, true);

    const skipped: { userId: string; reason: SkipReason }[] = [];
    if (input.copyPreviousRoster) {
      const previous = (
        await tx
          .select({ userId: rosterEntries.userId, isCaptain: rosterEntries.isCaptain })
          .from(rosterEntries)
          .where(and(eq(rosterEntries.seasonTeamId, lastId), isNull(rosterEntries.leftAt)))
          .orderBy(rosterEntries.joinedAt)
      ).filter((e) => e.userId !== input.byUserId);
      const named = await usersWithInGameName(tx, previous.map((e) => e.userId), input.now);
      let size = 1;
      for (const e of previous) {
        if (!named.has(e.userId)) skipped.push({ userId: e.userId, reason: "NO_IN_GAME_NAME" });
        else if (await activeSeasonTeamOf(tx, season.id, e.userId)) {
          skipped.push({ userId: e.userId, reason: "ALREADY_IN_TEAM" });
        } else if (size >= ROSTER_MAX) skipped.push({ userId: e.userId, reason: "ROSTER_FULL" });
        else {
          await insertEntry(e.userId, e.isCaptain);
          size++;
        }
      }
    }
    return { seasonTeamId, skipped };
  });
}

export async function setCaptain(
  db: Db,
  input: { seasonTeamId: string; targetUserId: string; isCaptain: boolean; byUserId: string },
): Promise<void> {
  await db.transaction(async (tx) => {
    await assertCaptain(tx, input.byUserId, input.seasonTeamId);
    const active = await tx
      .select({ id: rosterEntries.id, userId: rosterEntries.userId, isCaptain: rosterEntries.isCaptain })
      .from(rosterEntries)
      .where(and(eq(rosterEntries.seasonTeamId, input.seasonTeamId), isNull(rosterEntries.leftAt)));
    const target = active.find((e) => e.userId === input.targetUserId);
    if (!target) throw new NotAMemberError(input.targetUserId, input.seasonTeamId);
    if (!input.isCaptain && target.isCaptain && active.filter((e) => e.isCaptain).length <= 1) {
      throw new LastCaptainError(input.seasonTeamId);
    }
    await tx.update(rosterEntries).set({ isCaptain: input.isCaptain }).where(eq(rosterEntries.id, target.id));
  });
}

export async function teamRoster(db: Db, seasonTeamId: string) {
  const [head] = await db
    .select({ team: teams, season: seasons, division: divisions })
    .from(seasonTeams)
    .innerJoin(teams, eq(teams.id, seasonTeams.teamId))
    .innerJoin(seasons, eq(seasons.id, seasonTeams.seasonId))
    .leftJoin(divisions, eq(divisions.id, seasonTeams.divisionId))
    .where(eq(seasonTeams.id, seasonTeamId));
  if (!head) throw new TeamNotFoundError(seasonTeamId);
  const rows = await db
    .select({
      userId: users.id,
      discordUsername: users.discordUsername,
      isCaptain: rosterEntries.isCaptain,
      joinedAt: rosterEntries.joinedAt,
    })
    .from(rosterEntries)
    .innerJoin(users, eq(users.id, rosterEntries.userId))
    .where(and(eq(rosterEntries.seasonTeamId, seasonTeamId), isNull(rosterEntries.leftAt)))
    .orderBy(rosterEntries.joinedAt);
  const names = await db
    .select({ userId: inGameNames.userId, name: inGameNames.name })
    .from(inGameNames)
    .where(inArray(inGameNames.userId, rows.map((r) => r.userId)))
    .orderBy(desc(inGameNames.validFrom), desc(inGameNames.createdAt));
  const current = new Map<string, string>();
  for (const n of names) if (!current.has(n.userId)) current.set(n.userId, n.name);
  return {
    team: head.team,
    season: head.season,
    division: head.division,
    members: rows.map((r) => ({ ...r, inGameName: current.get(r.userId) ?? null })),
  };
}

export type MyTeam = {
  teamId: string;
  teamName: string;
  seasonId: string;
  seasonName: string;
  seasonStatus: "registration" | "running";
  seasonTeamId: string;
  isCaptain: boolean;
};
export type ReregistrableTeam = {
  teamId: string;
  teamName: string;
  lastSeasonId: string;
  lastSeasonTeamId: string;
};

/**
 * Équipes du joueur dans les saisons ouvertes/en cours de l'organisation, plus les équipes
 * dont il était capitaine à leur dernière saison (réinscriptibles).
 */
export async function myTeams(
  db: Db,
  userId: string,
  organizationId: string,
): Promise<{ current: MyTeam[]; reregistrable: ReregistrableTeam[] }> {
  const currentRows = await db
    .select({
      teamId: teams.id, teamName: teams.name, seasonId: seasons.id, seasonName: seasons.name,
      seasonStatus: seasons.status, seasonTeamId: seasonTeams.id, isCaptain: rosterEntries.isCaptain,
    })
    .from(rosterEntries)
    .innerJoin(seasonTeams, eq(seasonTeams.id, rosterEntries.seasonTeamId))
    .innerJoin(teams, eq(teams.id, seasonTeams.teamId))
    .innerJoin(seasons, eq(seasons.id, seasonTeams.seasonId))
    .where(
      and(
        eq(rosterEntries.userId, userId),
        isNull(rosterEntries.leftAt),
        eq(seasons.organizationId, organizationId),
        inArray(seasons.status, ["registration", "running"]),
      ),
    );
  const current = currentRows as MyTeam[];

  // Dernière season_teams de chaque équipe de l'organisation où l'utilisateur a été capitaine.
  const captained = await db
    .selectDistinct({ teamId: seasonTeams.teamId })
    .from(rosterEntries)
    .innerJoin(seasonTeams, eq(seasonTeams.id, rosterEntries.seasonTeamId))
    .where(
      and(
        eq(rosterEntries.userId, userId),
        eq(rosterEntries.isCaptain, true),
        isNull(rosterEntries.leftAt),
        eq(seasonTeams.organizationId, organizationId),
      ),
    );
  const reregistrable: ReregistrableTeam[] = [];
  for (const { teamId } of captained) {
    const lastId = await lastSeasonTeamId(db, teamId);
    if (!lastId) continue;
    const [last] = await db
      .select({ seasonId: seasonTeams.seasonId, teamName: teams.name })
      .from(seasonTeams)
      .innerJoin(teams, eq(teams.id, seasonTeams.teamId))
      .where(eq(seasonTeams.id, lastId));
    const [cap] = await db
      .select({ id: rosterEntries.id })
      .from(rosterEntries)
      .where(
        and(
          eq(rosterEntries.seasonTeamId, lastId),
          eq(rosterEntries.userId, userId),
          eq(rosterEntries.isCaptain, true),
          isNull(rosterEntries.leftAt),
        ),
      );
    if (!cap || !last) continue;
    // Déjà inscrite dans une saison ouverte/en cours : pas réinscriptible.
    if (current.some((c) => c.teamId === teamId)) continue;
    reregistrable.push({ teamId, teamName: last.teamName, lastSeasonId: last.seasonId, lastSeasonTeamId: lastId });
  }
  return { current, reregistrable };
}
