import { computeStandings, type StandingRow } from "@splat-league/core";
import { and, asc, desc, eq, inArray } from "drizzle-orm";
import type { Db } from "../client";
import { divisions, matches, organizations, seasonTeams, seasons, teams, users } from "../schema";
import { isConcluded, scores } from "./match-scores";

export type DivisionStandings = {
  division: { id: string; name: string; rank: number };
  season: { id: string; name: string; status: "draft" | "registration" | "running" | "finished" };
  rows: Array<StandingRow & { teamName: string }>;
};

/** Classement d'une division (saison régulière et départage ; playoffs exclus), `null` si elle n'existe pas. */
export async function divisionStandings(db: Db, divisionId: string): Promise<DivisionStandings | null> {
  const [head] = await db
    .select({
      division: { id: divisions.id, name: divisions.name, rank: divisions.rank },
      season: { id: seasons.id, name: seasons.name, status: seasons.status },
    })
    .from(divisions)
    .innerJoin(seasons, eq(seasons.id, divisions.seasonId))
    .where(eq(divisions.id, divisionId));
  if (!head) return null;

  const members = await db
    .select({ id: seasonTeams.id, name: teams.name })
    .from(seasonTeams)
    .innerJoin(teams, eq(teams.id, seasonTeams.teamId))
    .where(eq(seasonTeams.divisionId, divisionId));
  const counted = (
    await db
      .select()
      .from(matches)
      .where(and(eq(matches.divisionId, divisionId), inArray(matches.kind, ["regular", "tiebreak"])))
  ).filter(isConcluded);
  const byId = await scores(db, counted);
  const standings = computeStandings(
    members.map((t) => t.id),
    counted.map((m) => ({ kind: m.kind, teamA: m.teamAId, teamB: m.teamBId, scoreA: byId.get(m.id)!.a, scoreB: byId.get(m.id)!.b })),
  );
  const names = new Map(members.map((t) => [t.id, t.name]));
  return { ...head, rows: standings.map((r) => ({ ...r, teamName: names.get(r.teamId)! })) };
}

/** Saisons de l'organisation (plus récente d'abord) avec leurs divisions triées par rang. */
export async function listSeasonsWithDivisions(db: Db, organizationId: string) {
  const ss = await db
    .select({ id: seasons.id, name: seasons.name, status: seasons.status, firstMonday: seasons.firstMonday })
    .from(seasons)
    .where(eq(seasons.organizationId, organizationId))
    .orderBy(desc(seasons.firstMonday));
  const ds = ss.length
    ? await db
        .select({ id: divisions.id, seasonId: divisions.seasonId, name: divisions.name, rank: divisions.rank })
        .from(divisions)
        .where(inArray(divisions.seasonId, ss.map((s) => s.id)))
        .orderBy(asc(divisions.rank))
    : [];
  return ss.map((s) => ({
    ...s,
    divisions: ds.filter((d) => d.seasonId === s.id).map(({ seasonId: _, ...d }) => d),
  }));
}

/** Crée ou met à jour (pseudo Discord) l'utilisateur identifié par son id Discord. */
export async function upsertDiscordUser(db: Db, input: { discordId: string; discordUsername: string }): Promise<{ id: string }> {
  const [row] = await db
    .insert(users)
    .values(input)
    .onConflictDoUpdate({ target: users.discordId, set: { discordUsername: input.discordUsername } })
    .returning({ id: users.id });
  return row!;
}

export async function organizationByGuildId(db: Db, guildId: string) {
  const [org] = await db.select().from(organizations).where(eq(organizations.discordGuildId, guildId));
  return org ?? null;
}

export async function userById(db: Db, id: string) {
  const [user] = await db.select({ id: users.id, discordUsername: users.discordUsername }).from(users).where(eq(users.id, id));
  return user ?? null;
}
