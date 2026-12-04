import { describe, expect, test } from "vitest";
import { createTestDb } from "../test-db";
import { organizations } from "../schema";
import { organizationByGuildId } from "./organizations";

describe("organizationByGuildId", () => {
  test("renvoie l'organisation du serveur, null pour un serveur inconnu", async () => {
    const db = await createTestDb();
    await db.insert(organizations).values({ discordGuildId: "g1", name: "Ligue" });
    expect((await organizationByGuildId(db, "g1"))?.name).toBe("Ligue");
    expect(await organizationByGuildId(db, "g2")).toBeNull();
  });
});
