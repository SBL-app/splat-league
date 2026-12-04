import { Routes } from "discord.js";

/** Sous-ensemble de REST utilisé ; permet un faux client dans les tests. */
export type RestLike = { put(route: `/${string}`, options: { body: unknown }): Promise<unknown> };

export type RegisterMode = "register" | "clear-global" | "clear-guild";

export function parseMode(args: string[]): RegisterMode {
  const flags = args.filter((a) => a.startsWith("--"));
  const known = flags.filter((f) => f === "--clear-global" || f === "--clear-guild");
  if (flags.length !== known.length || known.length > 1 || args.length !== flags.length) {
    throw new Error("Usage : register-commands [--clear-global | --clear-guild] (options exclusives)");
  }
  return known[0] === "--clear-global" ? "clear-global" : known[0] === "--clear-guild" ? "clear-guild" : "register";
}

export async function runRegistration(
  rest: RestLike,
  mode: RegisterMode,
  ids: { clientId: string; guildId: string },
  definitions: { name: string }[],
  log: (line: string) => void = console.log,
): Promise<void> {
  if (mode === "clear-global") {
    await rest.put(Routes.applicationCommands(ids.clientId), { body: [] });
    log("Commandes globales remplacées par une liste vide.");
    return;
  }
  const body = mode === "clear-guild" ? [] : definitions;
  await rest.put(Routes.applicationGuildCommands(ids.clientId, ids.guildId), { body });
  log(
    mode === "clear-guild"
      ? `Commandes du serveur ${ids.guildId} vidées.`
      : `Commandes du serveur ${ids.guildId} remplacées par : ${definitions.map((d) => `/${d.name}`).join(", ")}.`,
  );
}
