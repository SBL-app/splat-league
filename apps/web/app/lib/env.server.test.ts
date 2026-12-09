import { describe, expect, test } from "vitest";
import { parseEnv } from "./env.server";

const base = {
  DATABASE_URL: "postgres://db", SESSION_SECRET: "a, b", DISCORD_CLIENT_ID: "id", DISCORD_CLIENT_SECRET: "sec",
  DISCORD_REDIRECT_URI: "http://localhost:3000/auth/discord/callback", DISCORD_GUILD_ID: "g",
};

describe("parseEnv", () => {
  test("port par défaut et secrets multiples", () => {
    const env = parseEnv(base);
    expect(env.PORT).toBe(3000);
    expect(env.SESSION_SECRET).toEqual(["a", "b"]);
  });
  test("une variable manquante est nommée", () => {
    expect(() => parseEnv({ ...base, DISCORD_GUILD_ID: undefined })).toThrow(/DISCORD_GUILD_ID/);
  });
});
