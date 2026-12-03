import type { ImportedBattle, ModeId, Side, StageId } from "@splat-league/core";
import { sql } from "drizzle-orm";
import {
  boolean, check, date, foreignKey, index, integer, jsonb, pgEnum, pgTable, primaryKey, text, timestamp, unique,
  uniqueIndex, uuid,
} from "drizzle-orm/pg-core";

const id = () => uuid("id").primaryKey().defaultRandom();
const createdAt = () => timestamp("created_at", { withTimezone: true }).notNull().defaultNow();
const ts = (name: string) => timestamp(name, { withTimezone: true });
const orgId = () =>
  uuid("organization_id").notNull().references(() => organizations.id, { onDelete: "cascade" });
const sideCheck = (name: string, col: { name: string }) =>
  check(name, sql.raw(`"${col.name}" IN ('A','B')`));

export const seasonStatus = pgEnum("season_status", ["draft", "registration", "running", "finished"]);
export const rosterMoveKind = pgEnum("roster_move_kind", ["add", "transfer", "leave"]);
export const rosterMoveStatus = pgEnum("roster_move_status", ["pending_player", "pending_staff", "approved", "rejected"]);
export const weekKind = pgEnum("week_kind", ["regular", "catchup", "tiebreak", "playoff"]);
export const mapMode = pgEnum("map_mode", ["imposed", "pickban"]);
export const matchKind = pgEnum("match_kind", ["regular", "tiebreak", "playoff"]);
export const matchStatus = pgEnum("match_status", [
  "unscheduled", "scheduled", "in_progress", "awaiting_validation", "validated", "disputed",
  "staff_decision", "forfeit",
]);
export const slotStatus = pgEnum("slot_status", ["open", "accepted", "withdrawn"]);
export const postponementStatus = pgEnum("postponement_status", ["pending_team", "pending_staff", "approved", "rejected"]);
export const pickbanKind = pgEnum("pickban_kind", ["ban", "pick"]);
export const disputeStatus = pgEnum("dispute_status", ["open", "resolved"]);

export const organizations = pgTable("organizations", {
  id: id(),
  discordGuildId: text("discord_guild_id").notNull().unique(),
  name: text("name").notNull(),
  timezone: text("timezone").notNull().default("Europe/Paris"),
  pickbanTimeoutSec: integer("pickban_timeout_sec").notNull().default(120),
  adminRoleId: text("admin_role_id"),
  staffRoleId: text("staff_role_id"),
  staffChannelId: text("staff_channel_id"),
  /** Import obligatoire : au moins un joueur lié par équipe pour s'inscrire à une saison. */
  importRequired: boolean("import_required").notNull().default(false),
  createdAt: createdAt(),
});

export const users = pgTable("users", {
  id: id(),
  discordId: text("discord_id").notNull().unique(),
  discordUsername: text("discord_username").notNull(),
  /** Id npln : rattaché au premier import sans ambiguïté, fait foi ensuite sur le pseudo. */
  nplnId: text("npln_id").unique(),
  createdAt: createdAt(),
});

/** Liaison Nintendo : `session_token` chiffré (AES-256-GCM, clé hors base). Déliage = suppression de la ligne. */
export const nintendoLinks = pgTable("nintendo_links", {
  userId: uuid("user_id").primaryKey().references(() => users.id, { onDelete: "cascade" }),
  sessionToken: text("session_token").notNull(),
  createdAt: createdAt(),
});

export const inGameNames = pgTable("in_game_names", {
  id: id(),
  userId: uuid("user_id").notNull().references(() => users.id, { onDelete: "cascade" }),
  name: text("name").notNull(),
  validFrom: ts("valid_from").notNull().defaultNow(),
  createdAt: createdAt(),
});

export const leagues = pgTable("leagues", {
  id: id(),
  organizationId: orgId(),
  name: text("name").notNull(),
  createdAt: createdAt(),
});

export const seasons = pgTable(
  "seasons",
  {
    id: id(),
    organizationId: orgId(),
    leagueId: uuid("league_id").notNull().references(() => leagues.id, { onDelete: "cascade" }),
    name: text("name").notNull(),
    status: seasonStatus("status").notNull().default("draft"),
    firstMonday: date("first_monday").notNull(),
    catchupWeeks: integer("catchup_weeks").notNull().default(1),
    createdAt: createdAt(),
  },
  (t) => [check("seasons_catchup_weeks", sql`${t.catchupWeeks} BETWEEN 1 AND 2`)],
);

export const divisions = pgTable(
  "divisions",
  {
    id: id(),
    organizationId: orgId(),
    seasonId: uuid("season_id").notNull().references(() => seasons.id, { onDelete: "cascade" }),
    rank: integer("rank").notNull(),
    name: text("name").notNull(),
    discordCategoryId: text("discord_category_id"),
    resultsChannelId: text("results_channel_id"),
    weeklyChannelId: text("weekly_channel_id"),
    chatChannelId: text("chat_channel_id"),
    /** Top N qualifié en playoffs ; null = playoffs désactivés. */
    playoffTeams: integer("playoff_teams"),
    createdAt: createdAt(),
  },
  (t) => [
    unique().on(t.seasonId, t.rank),
    check("divisions_rank", sql`${t.rank} >= 1`),
    check("divisions_playoff_teams", sql`${t.playoffTeams} IN (2, 4, 8)`),
  ],
);

export const divisionStaff = pgTable(
  "division_staff",
  {
    organizationId: orgId(),
    divisionId: uuid("division_id").notNull().references(() => divisions.id, { onDelete: "cascade" }),
    userId: uuid("user_id").notNull().references(() => users.id, { onDelete: "cascade" }),
    createdAt: createdAt(),
  },
  (t) => [primaryKey({ columns: [t.divisionId, t.userId] })],
);

export const teams = pgTable(
  "teams",
  { id: id(), organizationId: orgId(), name: text("name").notNull(), createdAt: createdAt() },
  (t) => [unique().on(t.organizationId, t.name)],
);

export const seasonTeams = pgTable(
  "season_teams",
  {
    id: id(),
    organizationId: orgId(),
    seasonId: uuid("season_id").notNull().references(() => seasons.id, { onDelete: "cascade" }),
    teamId: uuid("team_id").notNull().references(() => teams.id, { onDelete: "cascade" }),
    divisionId: uuid("division_id").references(() => divisions.id, { onDelete: "set null" }),
    createdAt: createdAt(),
  },
  (t) => [unique().on(t.seasonId, t.teamId)],
);

export const rosterEntries = pgTable(
  "roster_entries",
  {
    id: id(),
    organizationId: orgId(),
    seasonId: uuid("season_id").notNull().references(() => seasons.id, { onDelete: "cascade" }),
    seasonTeamId: uuid("season_team_id").notNull().references(() => seasonTeams.id, { onDelete: "cascade" }),
    userId: uuid("user_id").notNull().references(() => users.id),
    isCaptain: boolean("is_captain").notNull().default(false),
    joinedAt: ts("joined_at").notNull().defaultNow(),
    leftAt: ts("left_at"),
    createdAt: createdAt(),
  },
  (t) => [uniqueIndex("roster_entries_active_player").on(t.seasonId, t.userId).where(sql`${t.leftAt} IS NULL`)],
);

export const rosterMoves = pgTable("roster_moves", {
  id: id(),
  organizationId: orgId(),
  seasonId: uuid("season_id").notNull().references(() => seasons.id, { onDelete: "cascade" }),
  kind: rosterMoveKind("kind").notNull(),
  userId: uuid("user_id").notNull().references(() => users.id),
  fromSeasonTeamId: uuid("from_season_team_id").references(() => seasonTeams.id),
  toSeasonTeamId: uuid("to_season_team_id").references(() => seasonTeams.id),
  consumesQuota: boolean("consumes_quota").notNull().default(false),
  status: rosterMoveStatus("status").notNull().default("pending_player"),
  decidedBy: uuid("decided_by").references(() => users.id),
  decidedAt: ts("decided_at"),
  createdAt: createdAt(),
});

export const teamInvites = pgTable("team_invites", {
  id: id(),
  organizationId: orgId(),
  seasonTeamId: uuid("season_team_id").notNull().references(() => seasonTeams.id, { onDelete: "cascade" }),
  token: text("token").notNull().unique(),
  expiresAt: ts("expires_at").notNull(),
  createdAt: createdAt(),
});

export const weeks = pgTable(
  "weeks",
  {
    id: id(),
    organizationId: orgId(),
    divisionId: uuid("division_id").notNull().references(() => divisions.id, { onDelete: "cascade" }),
    index: integer("index").notNull(),
    startsAt: ts("starts_at").notNull(),
    endsAt: ts("ends_at").notNull(),
    kind: weekKind("kind").notNull().default("regular"),
    mapMode: mapMode("map_mode").notNull().default("imposed"),
    game0Mode: text("game0_mode").$type<ModeId>(),
    game0Stage: text("game0_stage").$type<StageId>(),
    bansPerTurn: integer("bans_per_turn").notNull().default(1),
    createdAt: createdAt(),
  },
  (t) => [unique().on(t.divisionId, t.index)],
);

export const weekGames = pgTable(
  "week_games",
  {
    organizationId: orgId(),
    weekId: uuid("week_id").notNull().references(() => weeks.id, { onDelete: "cascade" }),
    number: integer("number").notNull(),
    mode: text("mode").$type<ModeId>().notNull(),
    stage: text("stage").$type<StageId>(),
    createdAt: createdAt(),
  },
  (t) => [primaryKey({ columns: [t.weekId, t.number] }), check("week_games_number", sql`${t.number} BETWEEN 1 AND 7`)],
);

export const weekPools = pgTable(
  "week_pools",
  {
    organizationId: orgId(),
    weekId: uuid("week_id").notNull().references(() => weeks.id, { onDelete: "cascade" }),
    mode: text("mode").$type<ModeId>().notNull(),
    allStages: boolean("all_stages").notNull().default(true),
    stages: text("stages").array().notNull().default(sql`'{}'::text[]`),
    createdAt: createdAt(),
  },
  (t) => [primaryKey({ columns: [t.weekId, t.mode] })],
);

export const matches = pgTable(
  "matches",
  {
    id: id(),
    organizationId: orgId(),
    divisionId: uuid("division_id").notNull().references(() => divisions.id, { onDelete: "cascade" }),
    weekId: uuid("week_id").notNull().references(() => weeks.id),
    originalWeekId: uuid("original_week_id").notNull().references(() => weeks.id),
    teamAId: uuid("team_a_id").notNull().references(() => seasonTeams.id),
    teamBId: uuid("team_b_id").notNull().references(() => seasonTeams.id),
    kind: matchKind("kind").notNull().default("regular"),
    status: matchStatus("status").notNull().default("unscheduled"),
    scheduledAt: ts("scheduled_at"),
    discordThreadId: text("discord_thread_id"),
    reportedBy: uuid("reported_by").references(() => users.id),
    validationDeadline: ts("validation_deadline"),
    forfeitLoser: text("forfeit_loser").$type<Side>(),
    /** Playoffs : tour (1 = premier) et position dans le tableau (0-based, ordre du tableau). */
    playoffRound: integer("playoff_round"),
    playoffPosition: integer("playoff_position"),
    createdAt: createdAt(),
  },
  (t) => [
    unique().on(t.divisionId, t.playoffRound, t.playoffPosition),
    check(
      "matches_playoff_slot",
      sql`(${t.kind}::text = 'playoff') = (${t.playoffRound} IS NOT NULL AND ${t.playoffPosition} IS NOT NULL)`,
    ),
    check("matches_distinct_teams", sql`${t.teamAId} <> ${t.teamBId}`),
    sideCheck("matches_forfeit_loser", { name: "forfeit_loser" }),
    check("matches_forfeit_consistency", sql`(${t.status} = 'forfeit') = (${t.forfeitLoser} IS NOT NULL)`),
  ],
);

export const slotProposals = pgTable("slot_proposals", {
  organizationId: orgId(),
  id: id(),
  matchId: uuid("match_id").notNull().references(() => matches.id, { onDelete: "cascade" }),
  proposedBy: uuid("proposed_by").notNull().references(() => users.id),
  startsAt: ts("starts_at").notNull(),
  status: slotStatus("status").notNull().default("open"),
  createdAt: createdAt(),
});

export const postponements = pgTable("postponements", {
  id: id(),
  organizationId: orgId(),
  matchId: uuid("match_id").notNull().references(() => matches.id, { onDelete: "cascade" }),
  seasonTeamId: uuid("season_team_id").notNull().references(() => seasonTeams.id),
  automatic: boolean("automatic").notNull().default(false),
  status: postponementStatus("status").notNull().default("pending_team"),
  createdAt: createdAt(),
});

export const games = pgTable(
  "games",
  {
    organizationId: orgId(),
    matchId: uuid("match_id").notNull().references(() => matches.id, { onDelete: "cascade" }),
    number: integer("number").notNull(),
    mode: text("mode").$type<ModeId>().notNull(),
    stage: text("stage").$type<StageId>().notNull(),
    winner: text("winner").$type<Side>().notNull(),
    createdAt: createdAt(),
  },
  (t) => [
    primaryKey({ columns: [t.matchId, t.number] }),
    check("games_number", sql`${t.number} BETWEEN 0 AND 7`),
    sideCheck("games_winner", { name: "winner" }),
  ],
);

/** Composition d'une manche (qui a joué de chaque côté), alimentée par l'import SplatNet 3 (ADR 0001). */
export const gamePlayers = pgTable(
  "game_players",
  {
    organizationId: orgId(),
    matchId: uuid("match_id").notNull(),
    gameNumber: integer("game_number").notNull(),
    side: text("side").$type<Side>().notNull(),
    userId: uuid("user_id").notNull().references(() => users.id),
    createdAt: createdAt(),
  },
  (t) => [
    primaryKey({ columns: [t.matchId, t.gameNumber, t.userId] }),
    foreignKey({ columns: [t.matchId, t.gameNumber], foreignColumns: [games.matchId, games.number] }).onDelete("cascade"),
    sideCheck("game_players_side", { name: "side" }),
    index().on(t.userId),
  ],
);

export const pickbanActions = pgTable(
  "pickban_actions",
  {
    organizationId: orgId(),
    id: id(),
    matchId: uuid("match_id").notNull().references(() => matches.id, { onDelete: "cascade" }),
    gameNumber: integer("game_number").notNull(),
    kind: pickbanKind("kind").notNull(),
    side: text("side").$type<Side>().notNull(),
    stage: text("stage").$type<StageId>(),
    timedOut: boolean("timed_out").notNull().default(false),
    at: ts("at").notNull().defaultNow(),
    createdAt: createdAt(),
  },
  (t) => [sideCheck("pickban_actions_side", { name: "side" }), index().on(t.matchId)],
);

export const disputes = pgTable("disputes", {
  id: id(),
  organizationId: orgId(),
  matchId: uuid("match_id").notNull().references(() => matches.id, { onDelete: "cascade" }),
  /** null : litige ouvert par l'import SplatNet 3. */
  openedBy: uuid("opened_by").references(() => users.id),
  reason: text("reason").notNull(),
  /** Mise en évidence (ex. manche et joueur non inscrit). */
  details: jsonb("details"),
  status: disputeStatus("status").notNull().default("open"),
  resolvedBy: uuid("resolved_by").references(() => users.id),
  resolution: text("resolution"),
  createdAt: createdAt(),
});

/**
 * Partie importée depuis SplatNet 3 pendant la fenêtre d'un match. `gameNumber` non null = associée à cette manche.
 * Les parties non associées sont purgées à la validation du match.
 */
export const importedBattles = pgTable(
  "imported_battles",
  {
    organizationId: orgId(),
    matchId: uuid("match_id").notNull().references(() => matches.id, { onDelete: "cascade" }),
    battleId: text("battle_id").notNull(),
    sourceUserId: uuid("source_user_id").references(() => users.id, { onDelete: "set null" }),
    playedAt: ts("played_at").notNull(),
    gameNumber: integer("game_number"),
    /** Partie normalisée (`ImportedBattle` de core, dates en ISO). */
    battle: jsonb("battle").$type<ImportedBattleJson>().notNull(),
    /** JSON brut SplatNet, conservé pour exploitation future (v3). */
    raw: jsonb("raw").notNull(),
    createdAt: createdAt(),
  },
  (t) => [primaryKey({ columns: [t.matchId, t.battleId] })],
);

export type ImportedBattleJson = Omit<ImportedBattle, "playedAt"> & { playedAt: string };
