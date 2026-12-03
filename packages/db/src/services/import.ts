import {
  type Association, type ExpectedGame, type ImportDecision, type ImportedBattle, type MatchScore, type RosterPlayer,
  type Side, associateGames, computeScore, decideImport,
} from "@splat-league/core";
import { and, asc, eq, gt, inArray, isNotNull, isNull, lte, or, sql } from "drizzle-orm";
import type { Db } from "../client";
import {
  disputes, gamePlayers, games, importedBattles, inGameNames, matches, nintendoLinks, pickbanActions, rosterEntries,
  users, weekGames, weeks,
} from "../schema";

/** Fenêtre d'import : de l'heure prévue du match à +2 h 30. */
export const IMPORT_WINDOW_MS = 150 * 60_000;
const IMPORTABLE = ["scheduled", "in_progress", "awaiting_validation"] as const;

export type ImportOutcome = ImportDecision | "PENDING";
export type FetchedBattle = { battle: ImportedBattle; raw: unknown };

export interface ImportContext {
  matchId: string;
  organizationId: string;
  scheduledAt: Date;
  expected: ExpectedGame[];
  /** Rosters à la date du match. */
  rosters: Record<Side, RosterPlayer[]>;
  /** Joueurs liés des deux équipes, jeton chiffré. */
  sources: { userId: string; sealedToken: string }[];
  /** Score déjà saisi à la main, s'il est complet. */
  manual?: MatchScore;
}

/** Matchs importables dont la fenêtre contient `now`. */
export async function matchesInImportWindow(db: Db, now: Date): Promise<string[]> {
  const rows = await db
    .select({ id: matches.id })
    .from(matches)
    .where(
      and(
        inArray(matches.status, [...IMPORTABLE]),
        lte(matches.scheduledAt, now),
        gt(matches.scheduledAt, new Date(now.getTime() - IMPORT_WINDOW_MS)),
      ),
    );
  return rows.map((r) => r.id);
}

export async function loadImportContext(db: Db, matchId: string): Promise<ImportContext> {
  const [m] = await db
    .select({ match: matches, week: weeks })
    .from(matches)
    .innerJoin(weeks, eq(weeks.id, matches.weekId))
    .where(eq(matches.id, matchId));
  if (!m?.match.scheduledAt) throw new Error(`Match ${matchId} not found or not scheduled`);
  const { match, week } = m;
  const at = match.scheduledAt!;

  const [planned, picks, players, manualGames] = await Promise.all([
    db.select().from(weekGames).where(eq(weekGames.weekId, week.id)).orderBy(asc(weekGames.number)),
    db
      .select({ number: pickbanActions.gameNumber, stage: pickbanActions.stage })
      .from(pickbanActions)
      .where(and(eq(pickbanActions.matchId, matchId), eq(pickbanActions.kind, "pick"), isNotNull(pickbanActions.stage))),
    db
      .select({
        userId: users.id, nplnId: users.nplnId, seasonTeamId: rosterEntries.seasonTeamId,
        sealedToken: nintendoLinks.sessionToken,
      })
      .from(rosterEntries)
      .innerJoin(users, eq(users.id, rosterEntries.userId))
      .leftJoin(nintendoLinks, eq(nintendoLinks.userId, users.id))
      .where(
        and(
          inArray(rosterEntries.seasonTeamId, [match.teamAId, match.teamBId]),
          lte(rosterEntries.joinedAt, at),
          or(isNull(rosterEntries.leftAt), gt(rosterEntries.leftAt, at)),
        ),
      ),
    db.select().from(games).where(eq(games.matchId, matchId)),
  ]);
  const names = players.length
    ? await db.select().from(inGameNames).where(inArray(inGameNames.userId, players.map((p) => p.userId)))
    : [];

  const pickOf = new Map(picks.map((p) => [p.number, p.stage]));
  const expected: ExpectedGame[] = planned.map((g) => ({ number: g.number, mode: g.mode, stage: g.stage ?? pickOf.get(g.number) ?? null }));
  if (week.game0Mode) expected.unshift({ number: 0, mode: week.game0Mode, stage: week.game0Stage });

  const rosters: Record<Side, RosterPlayer[]> = { A: [], B: [] };
  for (const p of players) {
    rosters[p.seasonTeamId === match.teamAId ? "A" : "B"].push({
      userId: p.userId,
      nplnId: p.nplnId,
      names: names.filter((n) => n.userId === p.userId).map((n) => ({ name: n.name, validFrom: n.validFrom })),
    });
  }
  const score = computeScore(manualGames);
  return {
    matchId, organizationId: match.organizationId, scheduledAt: at, expected, rosters,
    sources: players.flatMap((p) => (p.sealedToken ? [{ userId: p.userId, sealedToken: p.sealedToken }] : [])),
    manual: score.ok ? { a: score.value.a, b: score.value.b } : undefined,
  };
}

const toBattle = (r: typeof importedBattles.$inferSelect): ImportedBattle => ({ ...r.battle, playedAt: new Date(r.battle.playedAt) });
/** Victoires par côté sur les manches comptées. */
const wins = (a: Association) => ({
  a: a.games.filter((g) => g.number >= 1 && g.winner === "A").length,
  b: a.games.filter((g) => g.number >= 1 && g.winner === "B").length,
});

/**
 * Importe les parties d'un joueur lié : elles s'ajoutent à celles déjà conservées pour le match (autres cycles,
 * autres joueurs liés), puis le tout est ré-associé. Si un vainqueur à 4 manches est associé, écrit manches et
 * compositions puis valide le match ou ouvre un litige.
 */
export async function applyImport(
  db: Db,
  ctx: ImportContext,
  sourceUserId: string,
  fetched: readonly FetchedBattle[],
): Promise<ImportOutcome> {
  const end = ctx.scheduledAt.getTime() + IMPORT_WINDOW_MS;
  const inWindow = fetched.filter((f) => f.battle.playedAt >= ctx.scheduledAt && f.battle.playedAt.getTime() < end);
  const { matchId, organizationId } = ctx;

  return db.transaction(async (tx) => {
    if (inWindow.length) {
      await tx
        .insert(importedBattles)
        .values(
          inWindow.map((f) => ({
            organizationId, matchId, battleId: f.battle.id, sourceUserId, playedAt: f.battle.playedAt,
            battle: { ...f.battle, playedAt: f.battle.playedAt.toISOString() }, raw: f.raw ?? null,
          })),
        )
        .onConflictDoNothing();
    }
    const stored = (
      await tx
        .select()
        .from(importedBattles)
        .where(eq(importedBattles.matchId, matchId))
        .orderBy(asc(importedBattles.createdAt), asc(importedBattles.battleId))
    ).map(toBattle);

    // ponytail: une même partie vue par deux joueurs liés a des ids SplatNet différents ; on la reconnaît à
    // l'horodatage, au mode et à la carte. Deux lectures : première version vue, ou dernière version vue.
    const key = (b: ImportedBattle) => `${b.playedAt.toISOString()}|${b.mode}|${b.stage}`;
    const firstSeen = [...new Map(stored.toReversed().map((b) => [key(b), b])).values()];
    const lastSeen = [...new Map(stored.map((b) => [key(b), b])).values()];
    const associate = (battles: ImportedBattle[]) => associateGames({ expected: ctx.expected, rosters: ctx.rosters, battles });
    const [first, last] = [associate(firstSeen), associate(lastSeen)];
    const assoc = first.complete || !last.complete ? first : last;
    const other = assoc === first ? last : first;
    const divergent = wins(first).a !== wins(last).a || wins(first).b !== wins(last).b;
    return persist(tx, ctx, assoc, divergent ? { otherImport: wins(other) } : {});
  });
}

/** Secours staff : manches sélectionnées, dans l'ordre, parmi les parties importées conservées du match. */
export async function selectBattlesByStaff(db: Db, matchId: string, battleIds: readonly string[]): Promise<ImportOutcome> {
  const ctx = await loadImportContext(db, matchId);
  const rows = await db
    .select()
    .from(importedBattles)
    .where(and(eq(importedBattles.matchId, matchId), inArray(importedBattles.battleId, [...battleIds])));
  if (rows.length !== battleIds.length) throw new Error("Unknown imported battle for this match");
  const battles = battleIds.map((id) => toBattle(rows.find((r) => r.battleId === id)!));
  const assoc = associateGames({ expected: ctx.expected, rosters: ctx.rosters, battles, forced: true });
  return db.transaction((tx) => persist(tx, ctx, assoc, {}));
}

/** Conservation : à la validation d'un match (par import, saisie manuelle ou staff), seules les parties associées restent. */
export async function purgeUnassociatedBattles(db: Db, matchId: string): Promise<void> {
  await db.delete(importedBattles).where(and(eq(importedBattles.matchId, matchId), isNull(importedBattles.gameNumber)));
}

type Tx = Parameters<Parameters<Db["transaction"]>[0]>[0];

async function persist(
  tx: Tx, ctx: ImportContext, assoc: Association, opts: { otherImport?: MatchScore },
): Promise<ImportOutcome> {
  const { matchId, organizationId } = ctx;
  await tx.update(importedBattles).set({ gameNumber: null }).where(eq(importedBattles.matchId, matchId));
  for (const g of assoc.games) {
    await tx
      .update(importedBattles)
      .set({ gameNumber: g.number })
      .where(and(eq(importedBattles.matchId, matchId), eq(importedBattles.battleId, g.battleId)));
  }
  for (const b of assoc.nplnBindings) {
    // Un id npln déjà porté par un autre compte n'est pas rattaché (contrainte d'unicité).
    await tx
      .update(users)
      .set({ nplnId: b.nplnId })
      .where(and(eq(users.id, b.userId), isNull(users.nplnId), sql`not exists (select 1 from ${users} u where u.npln_id = ${b.nplnId})`));
  }

  if (!assoc.complete) {
    await tx.update(matches).set({ status: "in_progress" }).where(and(eq(matches.id, matchId), eq(matches.status, "scheduled")));
    return "PENDING";
  }
  const decision = decideImport({
    imported: wins(assoc), manual: ctx.manual, otherImport: opts.otherImport, hasUnregistered: assoc.unregistered.length > 0,
  });

  // L'import fait foi : il remplace les manches saisies à la main (compositions supprimées en cascade).
  await tx.delete(games).where(eq(games.matchId, matchId));
  await tx.insert(games).values(assoc.games.map(({ number, mode, stage, winner }) => ({ organizationId, matchId, number, mode, stage, winner })));
  const players = assoc.games.flatMap((g) =>
    SIDES.flatMap((side) => g.composition[side].map((userId) => ({ organizationId, matchId, gameNumber: g.number, side, userId }))),
  );
  if (players.length) await tx.insert(gamePlayers).values(players);

  if (decision === "DISPUTE_UNREGISTERED" || decision === "DISPUTE_IMPORTS") {
    await tx.insert(disputes).values({
      organizationId, matchId, reason: DISPUTE_REASON[decision], details: { unregistered: assoc.unregistered },
    });
    await tx.update(matches).set({ status: "disputed" }).where(eq(matches.id, matchId));
    return decision;
  }
  await tx.update(matches).set({ status: "validated", validationDeadline: null }).where(eq(matches.id, matchId));
  await purgeUnassociatedBattles(tx, matchId);
  return decision;
}

const SIDES = ["A", "B"] as const;
const DISPUTE_REASON = {
  DISPUTE_UNREGISTERED: "Joueur non inscrit détecté par l'import",
  DISPUTE_IMPORTS: "Imports divergents",
} as const;

/** Parties importées d'un match (historique où le staff sélectionne les manches). */
export function importedBattlesOf(db: Db, matchId: string) {
  return db.select().from(importedBattles).where(eq(importedBattles.matchId, matchId)).orderBy(asc(importedBattles.playedAt));
}
