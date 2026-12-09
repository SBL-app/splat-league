import { Client, Events, GatewayIntentBits, MessageFlags } from "discord.js";
import { createDb } from "@splat-league/db";
import { commands } from "./commands/index";
import { readBotEnv } from "./env";

const env = readBotEnv();
const db = createDb(env.DATABASE_URL);
const client = new Client({ intents: [GatewayIntentBits.Guilds] });

client.once(Events.ClientReady, (c) => console.log(`Connecté en tant que ${c.user.tag}`));
client.on(Events.Error, (err) => console.error("Erreur du client Discord :", err.message));

client.on(Events.InteractionCreate, async (interaction) => {
  if (!interaction.isChatInputCommand()) return;
  const flags = MessageFlags.Ephemeral;
  try {
    const command = commands.get(interaction.commandName);
    if (!command) return void (await interaction.reply({ content: "Commande inconnue.", flags }));
    const content = await command.execute(interaction, { db, version: env.APP_VERSION });
    await interaction.reply({ content, flags });
  } catch (err) {
    console.error(`Erreur dans /${interaction.commandName} :`, err);
    const content = "Une erreur est survenue.";
    await (interaction.deferred || interaction.replied
      ? interaction.followUp({ content, flags })
      : interaction.reply({ content, flags })
    ).catch(() => {});
  }
});

let stopping = false;
async function shutdown(signal: string) {
  if (stopping) return;
  stopping = true;
  console.log(`${signal} reçu, arrêt.`);
  const force = setTimeout(() => process.exit(1), 10_000);
  force.unref();
  try {
    await client.destroy();
    await (db as unknown as { $client: { end(): Promise<void> } }).$client.end();
    process.exit(0);
  } catch (err) {
    console.error("Erreur à l'arrêt :", err);
    process.exit(1);
  }
}
process.on("SIGTERM", () => void shutdown("SIGTERM"));
process.on("SIGINT", () => void shutdown("SIGINT"));

await client.login(env.DISCORD_TOKEN);
