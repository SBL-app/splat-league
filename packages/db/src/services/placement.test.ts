import { eq } from "drizzle-orm";
import { describe, expect, test } from "vitest";
import { createTestDb } from "@splat-league/db/test";
import { divisions, leagues, organizations, rosterEntries, seasonTeams, seasons, teams, users } from "../schema";
import { assignSeasonTeams, placementBoard, DivisionMismatchError, RosterTooSmallError } from "./placement";
import { ScheduleExistsError, SeasonNotEditableError, generateDivisionSchedule } from "./season";

let n = 0;
async function setup() {
  const db = await createTestDb();
  const [org] = await db.insert(organizations).values({ discordGuildId: "g1", name: "Org" }).returning();
  const [league] = await db.insert(leagues).values({ organizationId: org!.id, name: "L" }).returning();
  const orgId = org!.id;
  async function season(name: string, firstMonday: string, status: "registration" | "running" | "draft" = "registration") {
    const [s] = await db.insert(seasons).values({ organizationId: orgId, leagueId: league!.id, name, firstMonday, status }).returning();
    const d1 = (await db.insert(divisions).values({ organizationId: orgId, seasonId: s!.id, rank: 1, name: "D1" }).returning())[0]!;
    const d2 = (await db.insert(divisions).values({ organizationId: orgId, seasonId: s!.id, rank: 2, name: "D2" }).returning())[0]!;
    return { s: s!, d1, d2 };
  }
  async function team(seasonId: string, name: string, players: number, teamId?: string) {
    const tid = teamId ?? (await db.insert(teams).values({ organizationId: orgId, name }).returning())[0]!.id;
    const [st] = await db.insert(seasonTeams).values({ organizationId: orgId, seasonId, teamId: tid }).returning();
    for (let i = 0; i < players; i++) {
      const [u] = await db.insert(users).values({ discordId: `u${n}`, discordUsername: `u${n++}` }).returning();
      await db.insert(rosterEntries).values({ organizationId: orgId, seasonId, seasonTeamId: st!.id, userId: u!.id });
    }
    return st!;
  }
  const divOf = async (id: string) => (await db.select().from(seasonTeams).where(eq(seasonTeams.id, id)))[0]!.divisionId;
  return { db, season, team, divOf };
}

describe("assignSeasonTeams", () => {
  test("3 équipes dans 2 divisions, puis retour à null", async () => {
    const { db, season, team, divOf } = await setup();
    const { s, d1, d2 } = await season("S1", "2027-01-04");
    const [a, b, c] = [await team(s.id, "A", 4), await team(s.id, "B", 5), await team(s.id, "C", 4)];
    await assignSeasonTeams(db, {
      seasonId: s.id,
      assignments: [
        { seasonTeamId: a!.id, divisionId: d1.id },
        { seasonTeamId: b!.id, divisionId: d1.id },
        { seasonTeamId: c!.id, divisionId: d2.id },
      ],
    });
    expect([await divOf(a!.id), await divOf(b!.id), await divOf(c!.id)]).toEqual([d1.id, d1.id, d2.id]);
    const board = await placementBoard(db, s.id);
    expect(board.divisions.map((d) => d.teams.length)).toEqual([2, 1]);
    expect(board.unplaced).toEqual([]);

    await assignSeasonTeams(db, { seasonId: s.id, assignments: [{ seasonTeamId: a!.id, divisionId: null }] });
    expect(await divOf(a!.id)).toBeNull();
    const after = await placementBoard(db, s.id);
    expect(after.unplaced.map((r) => r.teamName)).toEqual(["A"]);
    expect(after.unplaced[0]!.rosterSize).toBe(4);
  });

  test("division d'une autre saison → DivisionMismatchError", async () => {
    const { db, season, team, divOf } = await setup();
    const { s } = await season("S1", "2027-01-04");
    const other = await season("S2", "2027-06-07");
    const a = await team(s.id, "A", 4);
    await expect(
      assignSeasonTeams(db, { seasonId: s.id, assignments: [{ seasonTeamId: a.id, divisionId: other.d1.id }] }),
    ).rejects.toBeInstanceOf(DivisionMismatchError);
    expect(await divOf(a.id)).toBeNull();
  });

  test("division avec calendrier : entrée et sortie refusées", async () => {
    const { db, season, team, divOf } = await setup();
    const { s, d1, d2 } = await season("S1", "2027-01-04");
    const [a, b, c, d] = [await team(s.id, "A", 4), await team(s.id, "B", 4), await team(s.id, "C", 4), await team(s.id, "D", 4)];
    await assignSeasonTeams(db, {
      seasonId: s.id,
      assignments: [a!, b!, c!].map((t) => ({ seasonTeamId: t.id, divisionId: d1.id })),
    });
    await generateDivisionSchedule(db, d1.id);
    await expect(
      assignSeasonTeams(db, { seasonId: s.id, assignments: [{ seasonTeamId: d!.id, divisionId: d1.id }] }),
    ).rejects.toBeInstanceOf(ScheduleExistsError);
    await expect(
      assignSeasonTeams(db, { seasonId: s.id, assignments: [{ seasonTeamId: a!.id, divisionId: null }] }),
    ).rejects.toBeInstanceOf(ScheduleExistsError);
    await expect(
      assignSeasonTeams(db, { seasonId: s.id, assignments: [{ seasonTeamId: a!.id, divisionId: d2.id }] }),
    ).rejects.toBeInstanceOf(ScheduleExistsError);
    expect(await divOf(a!.id)).toBe(d1.id);
    expect(await divOf(d!.id)).toBeNull();
  });

  test("équipe à 3 joueurs refusée, retour à null autorisé", async () => {
    const { db, season, team, divOf } = await setup();
    const { s, d1 } = await season("S1", "2027-01-04");
    const a = await team(s.id, "A", 3);
    const err = await assignSeasonTeams(db, { seasonId: s.id, assignments: [{ seasonTeamId: a.id, divisionId: d1.id }] }).catch((e) => e);
    expect(err).toBeInstanceOf(RosterTooSmallError);
    expect(err.seasonTeamId).toBe(a.id);
    await assignSeasonTeams(db, { seasonId: s.id, assignments: [{ seasonTeamId: a.id, divisionId: null }] });
    expect(await divOf(a.id)).toBeNull();
  });

  test("un joueur parti ne compte pas", async () => {
    const { db, season, team } = await setup();
    const { s, d1 } = await season("S1", "2027-01-04");
    const a = await team(s.id, "A", 4);
    await db.update(rosterEntries).set({ leftAt: new Date() }).where(eq(rosterEntries.seasonTeamId, a.id));
    await expect(
      assignSeasonTeams(db, { seasonId: s.id, assignments: [{ seasonTeamId: a.id, divisionId: d1.id }] }),
    ).rejects.toBeInstanceOf(RosterTooSmallError);
  });

  test("échec atomique : aucune écriture si une affectation est invalide", async () => {
    const { db, season, team, divOf } = await setup();
    const { s, d1 } = await season("S1", "2027-01-04");
    const a = await team(s.id, "A", 4);
    const b = await team(s.id, "B", 2);
    await expect(
      assignSeasonTeams(db, {
        seasonId: s.id,
        assignments: [{ seasonTeamId: a.id, divisionId: d1.id }, { seasonTeamId: b.id, divisionId: d1.id }],
      }),
    ).rejects.toBeInstanceOf(RosterTooSmallError);
    expect(await divOf(a.id)).toBeNull();
  });

  test("saison draft → SeasonNotEditableError ; running accepté", async () => {
    const { db, season, team } = await setup();
    const draft = await season("S0", "2026-01-05", "draft");
    const t0 = await team(draft.s.id, "X", 4);
    await expect(
      assignSeasonTeams(db, { seasonId: draft.s.id, assignments: [{ seasonTeamId: t0.id, divisionId: draft.d1.id }] }),
    ).rejects.toBeInstanceOf(SeasonNotEditableError);
    const run = await season("S1", "2027-01-04", "running");
    const t1 = await team(run.s.id, "Y", 4);
    await assignSeasonTeams(db, { seasonId: run.s.id, assignments: [{ seasonTeamId: t1.id, divisionId: run.d1.id }] });
  });
});

describe("placementBoard", () => {
  test("previousDivision renseignée pour une équipe réinscrite", async () => {
    const { db, season, team } = await setup();
    const old = await season("S1", "2026-09-07", "running");
    const [t] = await db.insert(teams).values({ organizationId: (await db.select().from(seasons))[0]!.organizationId, name: "Vet" }).returning();
    const oldSt = await team(old.s.id, "", 4, t!.id);
    await assignSeasonTeams(db, { seasonId: old.s.id, assignments: [{ seasonTeamId: oldSt.id, divisionId: old.d2.id }] });
    const cur = await season("S2", "2027-01-04");
    await team(cur.s.id, "Vet", 4, t!.id);
    await team(cur.s.id, "Newbie", 4);
    const board = await placementBoard(db, cur.s.id);
    const byName = Object.fromEntries(board.unplaced.map((r) => [r.teamName, r]));
    expect(byName.Vet!.previousDivision).toEqual({ seasonName: "S1", divisionName: "D2", rank: 2 });
    expect(byName.Newbie!.previousDivision).toBeNull();
  });
});
