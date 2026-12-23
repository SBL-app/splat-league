# Supervision

Objectif : savoir sans lire les journaux si le site répond, quelle version tourne, si la base est
joignable et à jour de ses migrations, si le bot est connecté à Discord et si la sauvegarde de la
nuit a réussi, et être alerté sinon.

Outil : **Uptime Kuma**, conservé avec son historique, ses notifications et sa page de statut. Il
devient le service `uptime-kuma` du projet Compose `league` (profil `live`), servi par Caddy sur
`MONITORING_DOMAIN` (`docs/production/caddy.md`). Il est raccordé aux réseaux `edge` (Caddy, sondes
externes) et `data` (sondes internes, réception des heartbeats du bot et de la sauvegarde).

Aucune valeur réelle ici : domaines, jetons de push et identifiants sont saisis dans l'interface
d'Uptime Kuma ou dans le `.env` du serveur (`docs/production/variables.md`).

## Sondes

En place depuis le 23 décembre 2026 (#247).

Réglages communs, sauf mention contraire : intervalle 60 s, **3 tentatives** avant alerte, notification
de résolution activée. Une panne est ainsi signalée en 3 min environ.

| Sonde | Type | Cible | Intervalle | Tentatives |
|---|---|---|---|---|
| Site | HTTP(s) — mot-clé | `https://<SITE_DOMAIN>/`, mot-clé présent sur l'accueil (nom court de la ligue) ; passe par Caddy : vérifie aussi le certificat, alerte d'expiration à 14 jours | 60 s | 3 |
| Santé applicative | HTTP(s) — requête JSON `$.status` = `ok` | `http://web:3000/healthz`, depuis le réseau interne | 60 s | 3 |
| PostgreSQL | PostgreSQL | `postgres:5432` sur le réseau `data` (chaîne de connexion saisie dans Uptime Kuma) | 120 s | 2 |
| Bot | Push | heartbeat du bot (`UPTIME_KUMA_PUSH_URL`), émis toutes les 60 s : alerte sans signal pendant 120 s | 120 s | 0 |
| Sauvegarde | Push | `BACKUP_UPTIME_KUMA_PUSH_URL` (`docs/production/sauvegarde.md`) | 93 600 s (26 h) | **0** |

Pourquoi chacune :

- **Site** : un 200 sur une page vide passerait une sonde de code HTTP ; le mot-clé garantit que la page
  servie est l'application. C'est aussi la sonde du certificat (renouvellement Caddy qui échoue en silence).
- **Santé applicative** : sonde centrale. Mesure l'application, pas Caddy (voir `/healthz` ci-dessous).
- **PostgreSQL** : diagnostic différentiel. Rouge avec la santé applicative : la base ; verte : l'application.
  Intervalle plus long pour ne pas ouvrir de connexions inutiles.
- **Bot** : le bot n'expose aucun port. Il pousse un heartbeat **seulement si la passerelle Discord est
  prête** : un processus vivant mais déconnecté (conteneur vert) est détecté.
- **Sauvegarde** : un dump par nuit ; 26 h laissent une marge au-delà de l'horaire `BACKUP_CRON`.

### `GET /healthz`

```json
{ "status": "ok", "version": "…", "commit": "…", "database": "ok", "migrations": { "applied": 4, "expected": 4, "pending": 0 } }
```

- `version` / `commit` : `APP_VERSION` / `APP_COMMIT` de l'image (défauts `dev` / `unknown`), publics.
- `database` : `ok` si `select 1` répond en moins de 2 s, sinon `down` (et `migrations` vaut `null`).
- `migrations` : `expected` = migrations embarquées dans le binaire, `applied` = lignes réussies de
  `_sqlx_migrations`, `pending` = migrations embarquées non appliquées. Après un retour au code précédent
  (migration expand déjà passée), `applied` dépasse `expected` sans rien mettre en attente.
- `status` : `ok` (HTTP 200) si base `ok` et `pending = 0`, sinon `degraded` (HTTP 503).
- Jamais de détail d'erreur, de nom d'hôte ni de latence dans la réponse.

Le `HEALTHCHECK` de l'image `web` lit la même route : un déploiement dont l'étape `migrate` a été sautée
rend le conteneur `unhealthy`, ce qui est voulu.

### Heartbeat du bot

- `UPTIME_KUMA_PUSH_URL` : URL de la sonde push, par le réseau `data` :
  `http://uptime-kuma:3001/api/push/<jeton>?status=up`. Secrète (le jeton est dans l'URL). Vide : aucune émission.
- `UPTIME_KUMA_PUSH_INTERVAL` : période en secondes, défaut `60`.
- Un échec du push est journalisé (sans l'URL) et n'arrête jamais le bot ; Uptime Kuma passe la sonde en
  `down` faute de signal.

### Signal de la sauvegarde

`BACKUP_UPTIME_KUMA_PUSH_URL` suit le même chemin : `http://uptime-kuma:3001/api/push/<jeton>`, sans paramètre
(`backup` est aussi sur `data`). Un échec de la sauvegarde passe la sonde en `down` tout de suite ; l'absence de signal,
après 26 h, à condition de laisser **0 tentative** : chaque tentative ajoute 26 h d'attente. Pour la relier après avoir créé la sonde : renseigner la variable dans le `.env`, puis

```sh
docker compose -f docker-compose.prod.yml --env-file .env --env-file deploy.env up -d --no-deps backup
docker exec league-backup-1 /usr/local/bin/backup.sh   # sauvegarde immédiate : la sonde passe au vert
```

`ALERT_DISCORD_WEBHOOK` reste vide : l'alerte passe par Uptime Kuma. Le renseigner n'ajoute qu'un second avertissement en
cas d'échec, utile seulement si Uptime Kuma est lui-même en panne.

## Pas de sonde « Docker Container »

L'ancienne plateforme surveillait aussi les conteneurs par l'API Docker. Ce n'est **pas repris**
(décision du propriétaire) : aucun service ne monte `/var/run/docker.sock`, et
`scripts/docker-smoke-compose.sh` échoue si l'un d'eux le fait.

Raison : `GET /containers/<id>/json`, la seule route dont la sonde a besoin, renvoie `Config.Env`, donc les
secrets de tous les conteneurs (mot de passe de la base, jeton Discord, secret de session…). Les donner à
`uptime-kuma`, exposé sur Internet par Caddy, revient à les exposer à la moindre faille de l'application ou
de son compte administrateur. Un montage en lecture seule (`:ro`) n'y change rien, ni un proxy filtrant
qui n'autorise que les conteneurs : il laisse passer cette route.

Couverture sans elle :

| Service | Couvert par |
|---|---|
| `web` | « Santé applicative » (`/healthz`) et « Site » |
| `bot` | heartbeat (« Bot ») |
| `postgres` | « PostgreSQL » et `database` de `/healthz` |
| `caddy` | « Site » (HTTPS et certificat) |
| `backup` | push de sauvegarde |

Seule perte : la détection d'un redémarrage en boucle entre deux sondes (`restart: unless-stopped`).
Elle se voit à la main avec `docker compose ps` (colonne `STATUS`) ou dans les journaux.

## Page de statut publique

Reprise telle quelle de l'ancienne instance (`https://<MONITORING_DOMAIN>/status/<slug>`), avec trois
sondes : **Site**, **Santé applicative**, **Bot**. PostgreSQL, sauvegarde et conteneurs restent internes.

## Alertes

Canal : le salon Discord technique existant, via la notification webhook **déjà configurée** dans Uptime
Kuma (reprise avec ses données). La rattacher à chaque nouvelle sonde. Les sondes « Site » et « Santé
applicative » alertent après 3 échecs (≈ 3 min) ; la notification de résolution suit le retour à la normale.

## Sondes de l'ancienne plateforme

Les données de l'ancienne instance sont **copiées** dans le volume `uptime_kuma_data` à la bascule
(commande dans #41), jamais partagées : une seule instance à la fois, l'ancien volume reste intact pour le
retour en arrière. Ensuite :

| Ancienne sonde | Devient |
|---|---|
| Front (HTTP + mot-clé) | repointée : « Site » |
| API `/api/health` | repointée sur `/healthz` : « Santé applicative » |
| PostgreSQL | repointée sur `postgres:5432` (réseau `data`) |
| Bot (push) | conservée : même sonde, son URL reportée dans `UPTIME_KUMA_PUSH_URL` du nouveau bot |
| Certificat TLS | couvert par « Site » (Caddy) |
| Conteneurs Docker | **supprimées** ; non remplacées (voir « Pas de sonde « Docker Container » ») |

Les sondes repointées gardent leur historique, leur notification et leur place sur la page publique. Les sondes de
conteneurs n'avaient plus d'objet : supprimées à la demande du propriétaire.

## Vérification après la bascule

Une supervision non testée est une hypothèse. À rejouer après toute modification du dispositif :

```sh
docker compose -f docker-compose.prod.yml stop web
# ~3 min : alertes « Santé applicative » et « Site » dans le salon technique
docker compose -f docker-compose.prod.yml start web
# notification de résolution sous ~1 min
```

Et, une fois : `/healthz` interrogé depuis le serveur (version et commit attendus), heartbeat du bot vert
dans Uptime Kuma, sonde de sauvegarde verte le lendemain matin.

Le bouton « Tester » de la notification vérifie seulement l'arrivée des messages dans le salon, sans couper le site.

Fait le 23 décembre 2026 : cinq sondes vertes, sauvegarde lancée à la main et reçue, message de test arrivé sur Discord.
Pas encore fait : la panne provoquée ci-dessus.
