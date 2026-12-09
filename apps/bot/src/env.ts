export type BotEnv = {
  DISCORD_TOKEN: string;
  DISCORD_CLIENT_ID: string;
  DISCORD_GUILD_ID: string;
  DATABASE_URL: string;
  APP_VERSION: string;
};

type Source = Record<string, string | undefined>;

function require(source: Source, names: string[]): Record<string, string> {
  const missing = names.filter((n) => !source[n]);
  if (missing.length > 0) throw new Error(`Variable d'environnement manquante : ${missing.join(", ")}`);
  return Object.fromEntries(names.map((n) => [n, source[n] as string]));
}

/** Variables du bot en marche : jamais DISCORD_GUILD_ID (réservée à register-commands). */
export function readBotEnv(source: Source = process.env): Omit<BotEnv, "DISCORD_GUILD_ID"> {
  const v = require(source, ["DISCORD_TOKEN", "DISCORD_CLIENT_ID", "DATABASE_URL"]);
  return {
    DISCORD_TOKEN: v.DISCORD_TOKEN!,
    DISCORD_CLIENT_ID: v.DISCORD_CLIENT_ID!,
    DATABASE_URL: v.DATABASE_URL!,
    APP_VERSION: source.APP_VERSION || "dev",
  };
}

/** Variables de register-commands. DISCORD_GUILD_ID n'est exigée que si l'option la concerne. */
export function readRegisterEnv(source: Source = process.env, needsGuild = true) {
  const v = require(source, ["DISCORD_TOKEN", "DISCORD_CLIENT_ID", ...(needsGuild ? ["DISCORD_GUILD_ID"] : [])]);
  return { token: v.DISCORD_TOKEN!, clientId: v.DISCORD_CLIENT_ID!, guildId: v.DISCORD_GUILD_ID ?? "" };
}
