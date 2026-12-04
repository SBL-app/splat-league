# @splat-league/bot

Bot Discord (discord.js) de la ligue. Un seul bot sert toutes les organisations : l'organisation est
identifiée par l'id du serveur Discord (`organizations.discord_guild_id`). Le bot lit la base via
`@splat-league/db`, n'expose aucun port et n'enregistre jamais ses commandes au démarrage.

## Essai en local

1. Créer une **application Discord de test**, distincte de celle de production
   (<https://discord.com/developers/applications>), puis son bot. Intent requis : `Guilds` seulement.
2. L'inviter sur un serveur de test (scopes `bot` et `applications.commands`).
3. Copier `.env.example` en `.env` et remplir `DISCORD_TOKEN`, `DISCORD_CLIENT_ID`, `DISCORD_GUILD_ID`
   (serveur de test) et `DATABASE_URL`. Ne jamais committer de valeur réelle.
4. Insérer la ligne `organizations` du serveur de test :
   ```sql
   INSERT INTO organizations (discord_guild_id, name) VALUES ('<id du serveur>', 'Ligue de test');
   ```
5. Construire puis enregistrer les commandes sur le serveur de test, puis lancer le bot :
   ```sh
   pnpm --filter @splat-league/bot build
   node --env-file=apps/bot/.env apps/bot/dist/register-commands.js
   node --env-file=apps/bot/.env apps/bot/dist/main.js
   ```

`register-commands` accepte, de façon exclusive, `--clear-global` (vide les commandes **globales** de
l'application) et `--clear-guild` (vide celles du serveur `DISCORD_GUILD_ID`). Chaque exécution affiche
ce qu'elle a remplacé.

## Variables

`DISCORD_TOKEN`, `DISCORD_CLIENT_ID`, `DISCORD_GUILD_ID` (register-commands), `DATABASE_URL`,
`APP_VERSION` (optionnelle, défaut `dev`).
