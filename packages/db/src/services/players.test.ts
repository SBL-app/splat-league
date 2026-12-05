import { describe, expect, test } from "vitest";
import { createTestDb } from "@splat-league/db/test";
import { inGameNames, users } from "../schema";
import {
  InvalidInGameNameError, PlayerNotFoundError, currentInGameName, declareInGameName, inGameNameHistory,
  normalizeInGameName, playerProfile,
} from "./players";

describe("normalizeInGameName", () => {
  test("valide", () => expect(normalizeInGameName("Inkling#1234")).toEqual({ ok: true, value: "Inkling#1234" }));
  test("espaces de bord retirés", () => expect(normalizeInGameName("  Ink#0001 \n")).toEqual({ ok: true, value: "Ink#0001" }));
  test("10 caractères OK", () => expect(normalizeInGameName("abcdefghij#1234").ok).toBe(true));
  test.each(["Ink1234", "Ink#123", "Ink#12345", "abcdefghijk#1234", "#1234", "", "   ", "I#nk#1234", "Ink#12a4"])(
    "refuse %j",
    (raw) => expect(normalizeInGameName(raw)).toEqual({ ok: false, error: "FORMAT" }),
  );
});

async function seed() {
  const db = await createTestDb();
  const [u] = await db.insert(users).values({ discordId: "d1", discordUsername: "alice" }).returning();
  return { db, userId: u!.id };
}

describe("pseudo en jeu", () => {
  const t1 = new Date("2027-01-01T10:00:00Z");
  const t2 = new Date("2027-02-01T10:00:00Z");

  test("première déclaration", async () => {
    const { db, userId } = await seed();
    expect(await currentInGameName(db, userId)).toBeNull();
    expect(await declareInGameName(db, { userId, name: " Ink#1234 ", now: t1 })).toEqual({ changed: true });
    expect(await currentInGameName(db, userId, t1)).toBe("Ink#1234");
  });

  test("changement : 2 lignes, historique du plus récent au plus ancien", async () => {
    const { db, userId } = await seed();
    await declareInGameName(db, { userId, name: "Ink#1234", now: t1 });
    expect(await declareInGameName(db, { userId, name: "Octo#9999", now: t2 })).toEqual({ changed: true });
    expect(await db.select().from(inGameNames)).toHaveLength(2);
    expect(await inGameNameHistory(db, userId)).toEqual([
      { name: "Octo#9999", validFrom: t2 },
      { name: "Ink#1234", validFrom: t1 },
    ]);
  });

  test("redéclaration identique : pas de nouvelle ligne", async () => {
    const { db, userId } = await seed();
    await declareInGameName(db, { userId, name: "Ink#1234", now: t1 });
    expect(await declareInGameName(db, { userId, name: "  Ink#1234", now: t2 })).toEqual({ changed: false });
    expect(await db.select().from(inGameNames)).toHaveLength(1);
  });

  test("currentInGameName à une date antérieure au changement", async () => {
    const { db, userId } = await seed();
    await declareInGameName(db, { userId, name: "Ink#1234", now: t1 });
    await declareInGameName(db, { userId, name: "Octo#9999", now: t2 });
    expect(await currentInGameName(db, userId, new Date("2027-01-15T00:00:00Z"))).toBe("Ink#1234");
    expect(await currentInGameName(db, userId, new Date("2026-12-31T00:00:00Z"))).toBeNull();
    expect(await currentInGameName(db, userId, t2)).toBe("Octo#9999");
  });

  test("format invalide et joueur inconnu", async () => {
    const { db, userId } = await seed();
    await expect(declareInGameName(db, { userId, name: "nope", now: t1 })).rejects.toBeInstanceOf(InvalidInGameNameError);
    await expect(
      declareInGameName(db, { userId: "00000000-0000-0000-0000-000000000000", name: "Ink#1234", now: t1 }),
    ).rejects.toBeInstanceOf(PlayerNotFoundError);
  });

  test("playerProfile", async () => {
    const { db, userId } = await seed();
    expect(await playerProfile(db, userId)).toEqual({ discordUsername: "alice", inGameName: null, history: [] });
    await declareInGameName(db, { userId, name: "Ink#1234", now: t1 });
    expect(await playerProfile(db, userId)).toEqual({
      discordUsername: "alice", inGameName: "Ink#1234", history: [{ name: "Ink#1234", validFrom: t1 }],
    });
  });
});
