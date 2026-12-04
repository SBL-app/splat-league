import { describe, expect, test } from "vitest";
import { createTestDb } from "@splat-league/db/test";
import { organizations } from "@splat-league/db";
import { NOT_CONFIGURED, statusReply } from "./statut";

describe("statusReply", () => {
  test("nom de l'organisation et version pour un serveur connu, message dédié sinon", async () => {
    const db = await createTestDb();
    await db.insert(organizations).values({ discordGuildId: "g1", name: "Ligue Test" });
    const known = await statusReply(db, "g1", "1.2.3");
    expect(known).toContain("Ligue Test");
    expect(known).toContain("1.2.3");
    expect(await statusReply(db, "inconnu", "dev")).toBe(NOT_CONFIGURED);
  });
});
