import type { ChatInputCommandInteraction } from "discord.js";
import type { Db } from "@splat-league/db";
import * as statut from "./statut";

export type CommandContext = { db: Db; version: string };
export type Command = {
  definition: { name: string };
  /** Renvoie le texte de la réponse éphémère. */
  execute(interaction: ChatInputCommandInteraction, ctx: CommandContext): Promise<string>;
};

export const commands = new Map<string, Command>([
  [
    statut.definition.name,
    {
      definition: statut.definition,
      execute: async (i, ctx) => (i.guildId ? statut.statusReply(ctx.db, i.guildId, ctx.version) : statut.NOT_CONFIGURED),
    },
  ],
]);

export const definitions = [...commands.values()].map((c) => c.definition);
