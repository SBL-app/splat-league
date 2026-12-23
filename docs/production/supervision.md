# Supervision

Disponibilité des services : Uptime Kuma, ci-dessous. Charge du serveur : Beszel, section « Ressources du VPS ».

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

## Ressources du VPS

Objectif : voir l'utilisation du serveur dans le temps, pour **anticiper une augmentation de capacité** (#255).

Outil : **Beszel**, deux services du projet Compose `league` (profil `live`). Uptime Kuma n'est pas remplacé.

- `beszel` : interface, historique et alertes. Publié sur `127.0.0.1:8090` seulement, jamais par Caddy.
- `beszel-agent` : lit les métriques de l'hôte. Sans réseau, sans privilège et **sans socket Docker** (voir « Pas de
  sonde « Docker Container » ») ; le hub le joint par un socket Unix partagé. Conséquence : ni détail par conteneur,
  ni trafic réseau du serveur.

Métriques : processeur, charge moyenne, mémoire, swap, espace et débit du disque. Le disque mesuré est celui qui porte
les données de Docker : la partition racine, sauf partitionnement particulier.

Coût mesuré en local le 23 décembre 2026 (version 0.21.2, un seul système) : environ 37 Mo de mémoire pour le hub et
16 Mo pour l'agent. À relever sur le VPS avec `docker stats --no-stream`.

### Accès

Par tunnel SSH, puis `http://localhost:8090` :

```sh
ssh -L 8090:127.0.0.1:8090 <utilisateur>@<serveur>
```

### Mise en service (une fois, par un humain)

Tant que `BESZEL_AGENT_KEY` est vide, `beszel-agent` redémarre en boucle (`no key provided`) : sans effet sur le reste.

1. Ouvrir l'interface et créer le compte administrateur, **juste après le déploiement** : le premier visiteur le crée.
2. « Add System » : nom `VPS`, hôte `/beszel_socket/beszel.sock`. Copier la clé publique affichée, puis enregistrer.
3. Renseigner `BESZEL_AGENT_KEY` dans le `.env`, **entre guillemets** (la clé contient une espace), puis :

   ```sh
   docker compose -f docker-compose.prod.yml --env-file .env --env-file deploy.env up -d --no-deps beszel-agent
   ```

   Le système passe au vert en une minute environ.
4. Comparer les valeurs affichées à `top`, `free -m` et `df -h /` sur le serveur.
5. Notifications : ajouter le webhook du salon Discord technique au format `discord://<jeton>@<identifiant>`, à partir
   de `https://discord.com/api/webhooks/<identifiant>/<jeton>`, puis envoyer le message de test.
6. Alertes du système, seuils de départ à ajuster après quelques semaines :

   | Ressource | Seuil | Durée |
   |---|---|---|
   | Processeur | 80 % | 15 min |
   | Mémoire | 85 % | 15 min |
   | Disque | 80 % | 15 min |

7. Abaisser un seuil sous la valeur actuelle, vérifier l'arrivée de l'alerte sur Discord, puis le rétablir.

### Décider d'augmenter le VPS

Beszel ne garde que **30 jours** d'historique (durée fixée dans son code, non réglable). Au-delà, noter chaque mois une
ligne dans le tableau : moyenne et pic sur 30 jours, espace disque utilisé.

| Mois | Processeur (moy. / pic) | Mémoire (moy. / pic) | Disque utilisé |
|---|---|---|---|
| | | | |

Augmenter la capacité si l'un de ces cas se présente :

- processeur ou mémoire au-dessus du seuil d'alerte de façon répétée, hors déploiement et sauvegarde ;
- swap utilisé en permanence, avec une mémoire proche du seuil ;
- disque plein à moins de **trois mois** au rythme du dernier mois : `espace libre / croissance mensuelle < 3`.
  Chercher d'abord ce qui grossit (images Docker, dumps, journaux).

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
