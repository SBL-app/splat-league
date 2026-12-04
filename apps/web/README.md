# @splat-league/web

Application web (React Router v7, framework mode) : classement public, connexion Discord, back-office staff.

## Lancer en local

```sh
docker compose -f docker-compose.dev.yml up -d          # Postgres (depuis la racine du dépôt)
export DATABASE_URL=postgres://splat:splat@localhost:5432/splat_league
pnpm --filter @splat-league/db migrate                  # applique les migrations
cp apps/web/.env.example apps/web/.env                  # puis renseigner les valeurs (jamais commitées)
pnpm --filter @splat-league/web dev                     # http://localhost:3000
```

Variables (voir `.env.example`) : `DATABASE_URL`, `SESSION_SECRET` (plusieurs secrets séparés par des virgules pour la
rotation ; le premier signe), `DISCORD_CLIENT_ID`, `DISCORD_CLIENT_SECRET`, `DISCORD_REDIRECT_URI`, `DISCORD_GUILD_ID`,
et `PORT` (optionnelle, 3000 par défaut). Une variable manquante fait échouer le démarrage en la nommant.

`react-router dev` ne lit pas `.env` tout seul : charger le fichier dans le shell, par exemple
`set -a; . apps/web/.env; set +a`.

## Application Discord de test

1. Créer une application sur <https://discord.com/developers/applications>.
2. Onglet *OAuth2* : ajouter la redirect URI `http://localhost:3000/auth/discord/callback`
   (identique à `DISCORD_REDIRECT_URI`) ; recopier le *Client ID* et le *Client Secret*.
3. `DISCORD_GUILD_ID` : identifiant du serveur Discord de test (mode développeur → clic droit sur le serveur).

Scopes demandés : `identify guilds.members.read`.

## Organisation de test

L'organisation courante est la ligne `organizations` dont `discord_guild_id = DISCORD_GUILD_ID` ; elle n'est jamais
créée automatiquement. Sans elle, les pages qui en ont besoin répondent 500.

```sql
INSERT INTO organizations (discord_guild_id, name, admin_role_id, staff_role_id)
VALUES ('<DISCORD_GUILD_ID>', 'Ma ligue', '<id du rôle admin>', '<id du rôle staff>');
```

## Build et exécution

```sh
pnpm --filter @splat-league/web build   # build/server et build/client
pnpm --filter @splat-league/web start   # react-router-serve, variables d'environnement requises
```

Les paquets `@splat-league/*` (TypeScript sans build) sont embarqués dans `build/server` (`ssr.noExternal`).
