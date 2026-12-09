import { SlashCommandBuilder } from "discord.js";
import { organizationByGuildId, type Db } from "@splat-league/db";

export const NOT_CONFIGURED = "Ce serveur n'est pas configuré pour la ligue.";

export async function statusReply(db: Db, guildId: string, version: string): Promise<string> {
  const org = await organizationByGuildId(db, guildId);
  if (!org) return NOT_CONFIGURED;
  return `Organisation : ${org.name}\nVersion du bot : ${version}`;
}

export const definition = new SlashCommandBuilder()
  .setName("statut")
  .setDescription("Affiche l'organisation du serveur et la version du bot")
  .toJSON();
