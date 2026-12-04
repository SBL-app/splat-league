import { describe, expect, test } from "vitest";
import { definitions } from "./commands/index";
import { parseMode, runRegistration, type RestLike } from "./registration";

function fakeRest() {
  const calls: { route: string; body: unknown }[] = [];
  const rest: RestLike = { put: async (route, { body }) => void calls.push({ route, body }) };
  return { rest, calls };
}
const ids = { clientId: "app1", guildId: "guild1" };

describe("register-commands", () => {
  test("sans option : enregistre sur le serveur", async () => {
    const { rest, calls } = fakeRest();
    const logs: string[] = [];
    await runRegistration(rest, parseMode([]), ids, definitions, (l) => logs.push(l));
    expect(calls).toEqual([{ route: "/applications/app1/guilds/guild1/commands", body: definitions }]);
    expect(logs[0]).toContain("/statut");
  });
  test("--clear-global vide les commandes globales", async () => {
    const { rest, calls } = fakeRest();
    await runRegistration(rest, parseMode(["--clear-global"]), ids, definitions, () => {});
    expect(calls).toEqual([{ route: "/applications/app1/commands", body: [] }]);
  });
  test("--clear-guild vide les commandes du serveur", async () => {
    const { rest, calls } = fakeRest();
    await runRegistration(rest, parseMode(["--clear-guild"]), ids, definitions, () => {});
    expect(calls).toEqual([{ route: "/applications/app1/guilds/guild1/commands", body: [] }]);
  });
  test("options exclusives et inconnues refusées", () => {
    expect(() => parseMode(["--clear-global", "--clear-guild"])).toThrow("Usage");
    expect(() => parseMode(["--autre"])).toThrow("Usage");
  });
});
