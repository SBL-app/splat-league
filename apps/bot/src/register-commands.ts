import { REST } from "discord.js";
import { definitions } from "./commands/index";
import { readRegisterEnv } from "./env";
import { parseMode, runRegistration } from "./registration";

const mode = parseMode(process.argv.slice(2));
const env = readRegisterEnv(process.env, mode !== "clear-global");
const rest = new REST({ version: "10" }).setToken(env.token);
await runRegistration(rest, mode, { clientId: env.clientId, guildId: env.guildId }, definitions);
