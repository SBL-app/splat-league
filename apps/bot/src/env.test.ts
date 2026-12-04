import { describe, expect, test } from "vitest";
import { readBotEnv, readRegisterEnv } from "./env";

const full = { DISCORD_TOKEN: "t", DISCORD_CLIENT_ID: "c", DATABASE_URL: "u" };

describe("env", () => {
  test("nomme la variable manquante", () => {
    expect(() => readBotEnv({ ...full, DATABASE_URL: "" })).toThrow("DATABASE_URL");
    expect(() => readBotEnv({ DISCORD_CLIENT_ID: "c", DATABASE_URL: "u" })).toThrow("DISCORD_TOKEN");
  });
  test("APP_VERSION vaut dev par défaut", () => {
    expect(readBotEnv(full).APP_VERSION).toBe("dev");
    expect(readBotEnv({ ...full, APP_VERSION: "1.0" }).APP_VERSION).toBe("1.0");
  });
  test("register-commands exige DISCORD_GUILD_ID sauf --clear-global", () => {
    const src = { DISCORD_TOKEN: "t", DISCORD_CLIENT_ID: "c" };
    expect(() => readRegisterEnv(src)).toThrow("DISCORD_GUILD_ID");
    expect(readRegisterEnv(src, false).clientId).toBe("c");
  });
});
