export type Env = {
  DATABASE_URL: string;
  SESSION_SECRET: string[];
  DISCORD_CLIENT_ID: string;
  DISCORD_CLIENT_SECRET: string;
  DISCORD_REDIRECT_URI: string;
  DISCORD_GUILD_ID: string;
  PORT: number;
  production: boolean;
};

const REQUIRED = [
  "DATABASE_URL", "SESSION_SECRET", "DISCORD_CLIENT_ID", "DISCORD_CLIENT_SECRET", "DISCORD_REDIRECT_URI", "DISCORD_GUILD_ID",
] as const;

/** Valide les variables d'environnement ; le message d'erreur nomme chaque variable manquante. */
export function parseEnv(source: Record<string, string | undefined>): Env {
  const missing = REQUIRED.filter((k) => !source[k]?.trim());
  if (missing.length) throw new Error(`Variable(s) d'environnement manquante(s) : ${missing.join(", ")}`);
  const get = (k: (typeof REQUIRED)[number]) => source[k]!.trim();
  const port = source.PORT?.trim() ? Number(source.PORT) : 3000;
  if (!Number.isInteger(port) || port < 1 || port > 65535) throw new Error("Variable d'environnement PORT invalide");
  return {
    DATABASE_URL: get("DATABASE_URL"),
    SESSION_SECRET: get("SESSION_SECRET").split(",").map((s) => s.trim()).filter(Boolean),
    DISCORD_CLIENT_ID: get("DISCORD_CLIENT_ID"),
    DISCORD_CLIENT_SECRET: get("DISCORD_CLIENT_SECRET"),
    DISCORD_REDIRECT_URI: get("DISCORD_REDIRECT_URI"),
    DISCORD_GUILD_ID: get("DISCORD_GUILD_ID"),
    PORT: port,
    production: source.NODE_ENV === "production",
  };
}

let cached: Env | undefined;
export const getEnv = (): Env => (cached ??= parseEnv(process.env));
