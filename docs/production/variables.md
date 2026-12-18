# Variables de production

Inventaire des variables d'environnement de la mise en production (SPEC.md §14-§15).
**Noms seulement** : le dépôt est public, aucune valeur n'y figure.

Règle : un agent ne lit jamais une valeur, il ne manipule que des noms. L'écriture du `.env`
du serveur et des secrets GitHub est une action humaine.

Légende « Source » : **générée** (par nous), **Discord** (fournie par le portail Discord),
**reprise** (valeur de l'ancienne production), **dérivée** (calculée à partir d'autres variables).

## 1. Serveur (`.env` du projet Compose)

| Nom | Consommateur(s) | Secret | Source | Obligatoire | Note |
|---|---|---|---|---|---|
| `POSTGRES_USER` | postgres, migrate, web, bot, backup | non | générée | oui | nouvelle valeur, nouvelle base |
| `POSTGRES_DB` | postgres, migrate, web, bot, backup | non | générée | oui | nouvelle valeur, nouvelle base |
| `POSTGRES_PASSWORD` | postgres, migrate, web, bot, backup | **oui** | générée : `openssl rand -hex 32` | oui | nouveau, ne pas réutiliser l'ancien |
| `DATABASE_URL` | migrate, web, bot | **oui** (contient le mot de passe) | dérivée | oui | composée dans `docker-compose.prod.yml` à partir des trois précédentes, jamais écrite à la main |
| `SESSION_SECRET` | web | **oui** | générée : `openssl rand -hex 32` | oui | liste séparée par des virgules : le premier signe, tous sont acceptés à la vérification (rotation) |
| `DISCORD_CLIENT_ID` | web, bot, `register-commands` | non | Discord (application de production) | oui | reprise de l'application existante |
| `DISCORD_CLIENT_SECRET` | web | **oui** | reprise | oui | |
| `DISCORD_REDIRECT_URI` | web | non | dérivée du domaine du site | oui | **change** : callback `/auth/discord/callback` sur le domaine du site, plus sur l'ancien domaine d'API ; à déclarer dans le portail Discord (#42) |
| `DISCORD_TOKEN` | bot, `register-commands` | **oui** | reprise (même bot) | oui | |
| `DISCORD_GUILD_ID` | web, `register-commands` | non | Discord | oui | serveur Discord de la ligue ; le bot en marche ne la lit pas ; `register-commands` ne l'exige pas avec `--clear-global` |
| `APP_ENV` | web | non | fixée à `production` | non | déjà positionnée par l'image `web` ; active le mode production (cookies `Secure`) |
| `PORT` | web | non | — | non | défaut `3000` ; ne pas changer (Caddy cible `web:3000`) |
| `SITE_DOMAIN` | caddy | non | — | oui | |
| `LEGACY_API_DOMAIN` | caddy | non | — | oui | redirigé vers le site |
| `MONITORING_DOMAIN` | caddy | non | reprise | oui | |
| `ACME_EMAIL` | caddy | non | — | oui | |
| `ACME_CA` | caddy | non | — | non | vide en production ; environnement de test de Let's Encrypt pour une répétition |
| `APP_VERSION`, `APP_COMMIT` | tous (images) | non | dérivée | oui | écrites par le CD dans `deploy.env`, pas dans `.env` |
| `IMAGE_PREFIX` | compose | non | dérivée | oui | écrite par le CD dans `deploy.env`, pas dans `.env` |
| `COMPOSE_PROFILES` | compose | non | — | non | vide avant la bascule, `live` après |
| `BACKUP_*`, `TZ` | backup | non | — | selon #37 | liste exacte fixée par #37, sauf `BACKUP_UPTIME_KUMA_PUSH_URL` (secret, ci-dessous) |
| `BACKUP_UPTIME_KUMA_PUSH_URL` | backup | **oui** (le jeton est dans l'URL) | Uptime Kuma | non | |
| `UPTIME_KUMA_PUSH_URL` | bot | **oui** (le jeton est dans l'URL) | Uptime Kuma | non | |
| `ALERT_DISCORD_WEBHOOK` | backup, web | **oui** | Discord ; reprise possible | non | |

## 2. GitHub Actions (secrets)

| Nom | Consommateur(s) | Secret | Source | Obligatoire | Note |
|---|---|---|---|---|---|
| `SSH_HOST` | CD | **oui** | reprise (secret d'organisation existant) | oui | |
| `SSH_USER` | CD | **oui** | reprise (secret d'organisation existant) | oui | |
| `SSH_KEY` | CD | **oui** | reprise (secret d'organisation existant) | oui | |
| `SSH_PORT` | CD | **oui** | reprise (secret d'organisation existant) | non | |
| `APP_DEPLOY_PATH` | CD | **oui** (chemin interne) | nouvelle valeur | oui | voir #38 |

## 3. Coffre Paperclip

Toutes les variables secrètes ci-dessus **sauf** `SSH_*` et `APP_DEPLOY_PATH` (qui vivent dans
les secrets GitHub) :

| Nom | Destination finale |
|---|---|
| `POSTGRES_PASSWORD` | `.env` du serveur |
| `SESSION_SECRET` | `.env` du serveur |
| `DISCORD_CLIENT_SECRET` | `.env` du serveur |
| `DISCORD_TOKEN` | `.env` du serveur |
| `BACKUP_UPTIME_KUMA_PUSH_URL` | `.env` du serveur |
| `UPTIME_KUMA_PUSH_URL` | `.env` du serveur |
| `ALERT_DISCORD_WEBHOOK` | `.env` du serveur |

`DATABASE_URL` est secrète mais dérivée : elle n'est jamais stockée, le fichier Compose la compose.

## 4. Abandonnées à la bascule

Elles restent dans le `.env` de l'ancienne pile tant que le retour en arrière est possible (#41).

| Nom | Justification |
|---|---|
| `APP_SECRET` | secret du framework de l'ancienne API, qui disparaît |
| `CORS_ALLOW_ORIGIN` | plus d'API séparée du site : même origine |
| `JWT_PASSPHRASE` | pas de JWT, session par cookie signé (#24) |
| `DISCORD_BOT_SECRET` | plus d'API HTTP entre site et bot (#31) |
| `DISCORD_BOT_NOTIFY_KEY` | idem (#31) ; le secret d'organisation du même nom n'est pas utilisé par ce dépôt |
| `FRONTEND_DOMAIN` | remplacée par `SITE_DOMAIN` |
| `API_DOMAIN` | remplacée par `LEGACY_API_DOMAIN` (redirection) |
| `FRONTEND_URL` | plus de front séparé |
| `SENTRY_DSN` | Sentry non retenu pour la première mise en production |
