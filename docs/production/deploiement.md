# Déploiement

Le déploiement est fait par `.github/workflows/cd.yml` (#38, #203, #204) : construction des images sur GitHub
Actions, puis déploiement sur le serveur par SSH. Le serveur ne construit rien.

## Déclencheurs

- **Push sur `main`** : construction des quatre images (`migrate`, `web`, `bot`, `backup`), publiées sur `ghcr.io`
  sous `ghcr.io/<propriétaire>/<dépôt>-<cible>:<SHA complet>`, puis déploiement de ce SHA.
- **`workflow_dispatch`** (onglet Actions, branche `main`) : même chose ; avec l'entrée `ref`, retour arrière
  (voir plus bas).

Jamais depuis une PR ni depuis un fork : le dépôt est public. `scripts/check-workflow-triggers.sh` (job `ci`) échoue
si un workflow qui lit un secret autre que `GITHUB_TOKEN` est déclenchable par `pull_request(_target)` ou `workflow_run`. Le job
`deploy` ne tourne que sur `refs/heads/main`, hors fork, dans l'environnement GitHub `production`.

## Activation : `DEPLOY_ENABLED`

Le job `deploy` ne tourne que si la **variable** du dépôt `DEPLOY_ENABLED` vaut `true`
(Settings → Secrets and variables → Actions → Variables). Elle est créée par un humain, **après** la protection de
l'environnement `production` (#206). Sans elle, `build` publie les images et `deploy` est sauté.

Pour geler le déploiement (fenêtre de bascule, incident) : passer `DEPLOY_ENABLED` à `false`. Les images continuent
d'être publiées à chaque push.

## Secrets (noms seulement)

| Nom | Usage |
|---|---|
| `SSH_HOST`, `SSH_USER`, `SSH_KEY` | connexion SSH (secrets d'organisation partagés avec ce dépôt) |
| `SSH_PORT` | optionnel, défaut `22` |
| `SSH_KNOWN_HOSTS` | clé d'hôte du serveur, épinglée (environnement `production`, voir plus bas) |
| `APP_DEPLOY_PATH` | répertoire de la nouvelle pile sur le serveur |
| `GITHUB_TOKEN` | publication des images (job `build`) |

**Le secret d'organisation `DEPLOY_PATH` n'est pas utilisé** : c'est le répertoire où les quatre dépôts de
l'ancienne plateforme déploient ensemble (`rsync --delete`, `docker compose up --remove-orphans` sur un même projet).
Y déployer écraserait l'ancienne pile, et inversement. Cette application a son propre répertoire
(`APP_DEPLOY_PATH`) et son propre projet Compose (`league`).

Prérequis côté registre : les paquets `ghcr.io` doivent être **publics** (le serveur tire sans identifiants). Un
paquet créé par une organisation est privé par défaut : à rendre public par un humain après le premier `build`.

## Ce qui part sur le serveur

Par `rsync`, sans `--delete` : `docker-compose.prod.yml`, `deploy/` et `deploy.env`. `deploy.env` est écrit par le
workflow et contient `APP_VERSION` (`git describe --tags --always`), `APP_COMMIT` (SHA) et `IMAGE_PREFIX`
(`ghcr.io/<propriétaire>/<dépôt>`). Le `.env` du serveur (secrets, `COMPOSE_PROFILES`) n'est **jamais lu ni écrasé**
par le workflow ; Compose lit les deux : `--env-file .env --env-file deploy.env`.

## Ordre côté serveur

`deploy/remote-deploy.sh`, envoyé par `ssh … bash -s` (la version du script est celle du commit qui déploie) :

1. verrou `flock` sur `/tmp/sbl-deploy.lock`, partagé avec l'ancienne plateforme (attente 300 s max) ;
2. `docker compose pull` (et `pull migrate`, profil `tools`) ;
3. `docker compose run --rm migrate` — en cas d'échec : arrêt, **aucun** redémarrage, job en échec
   (`docs/production/migrations.md`) ;
4. `docker compose up -d --remove-orphans` du projet `league` ;
5. attente de `web` `healthy` (90 s max), sinon job en échec (`docker compose ps` affiché, pas les journaux : ils
   seraient publics) ;
6. `docker image prune -f` (images non étiquetées seulement).

Avant la bascule, `COMPOSE_PROFILES` du `.env` serveur est vide : ni `caddy`, ni `uptime-kuma`, ni `bot`, ni Beszel. Rien à
changer dans le workflow le jour de la bascule.

Test sans Docker ni SSH : `scripts/test-remote-deploy.sh` (job `ci`), qui vérifie notamment qu'un `migrate` en échec
n'est suivi d'aucun `up`.

## Retour arrière

Actions → CD → Run workflow, branche `main`, entrée `ref` = **SHA complet** d'un commit de `main` dont les images
ont déjà été publiées. Le workflow :

- saute `build` ;
- vérifie que `ref` est un ancêtre de `main` (`git merge-base --is-ancestor`), sinon échoue ;
- déploie les images de ce SHA **sans** `migrate` : on ne dé-migre pas, l'ancien code tourne sur le nouveau schéma
  (expand/contract, `docs/production/migrations.md`).

Si les images de ce SHA n'existent pas, `pull` échoue avant tout redémarrage. Les fichiers copiés
(`docker-compose.prod.yml`, `deploy/`) et le script sont ceux de `main`, pas ceux de `ref` : un défaut introduit
dans ces fichiers se corrige par une PR de revert, pas par `ref`.

**Brouillon de pré-saison en cours** : avant de revenir à un commit antérieur à #232, vérifier qu'aucun n'existe.
L'ancien code ne connaît pas la publication (`weeks.published_at`) et afficherait ces matchs aux joueurs. Si la requête
renvoie une ligne, publier la semaine depuis le site, ou reporter le retour arrière :

```sql
select distinct w.id, w.index, w.starts_at from weeks w join matches m on m.week_id = w.id
where w.kind = 'preseason' and w.published_at is null and m.preseason_origin = 'proposed';
```

## Premier déploiement

Fait par un humain, après fusion, une fois `production` protégé, les secrets partagés et le `.env` du serveur en
place (`docs/production/variables.md`) :

1. créer la variable `DEPLOY_ENABLED` = `true` ;
2. Actions → CD → Run workflow sur `main`, `ref` vide ;
3. vérifier sur le serveur : `web` `healthy`, `curl -fsS http://127.0.0.1:3000/healthz` renvoie le commit attendu.

## Clé d'hôte SSH

La clé d'hôte du serveur est **épinglée** : le workflow écrit le secret `SSH_KNOWN_HOSTS` (secret de l'environnement
`production`) dans `~/.ssh/known_hosts` et se connecte avec `StrictHostKeyChecking yes`. Pas de `ssh-keyscan` dans le
workflow : un scan à chaque job ne détecterait pas une interception entre le runner et le serveur. Secret vide : le
job échoue (`SSH_KNOWN_HOSTS manquant`) avant toute connexion.

Obtention, hors bande, par un humain :

1. depuis une machine de confiance : `ssh-keyscan -p <port> <hôte>` ;
2. comparer les empreintes (`ssh-keygen -lf <fichier>`) à celles lues **sur le serveur** par une autre voie
   (console de l'hébergeur ou session déjà de confiance) : `ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub` ;
3. enregistrer les lignes vérifiées comme valeur du secret. Le nom d'hôte doit être celui de `SSH_HOST` ; si le port
   n'est pas 22, au format `[hôte]:port` (ce que produit `ssh-keyscan -p`).

À refaire si la clé d'hôte du serveur change (réinstallation) : le déploiement échoue jusque-là.

## Mises à jour du serveur

Hors du CD, volontairement : le CD ne tourne qu'au push sur `main`, et un `apt upgrade` en échec ou un redémarrage ne doit pas faire échouer un déploiement sans rapport.

Le serveur (Ubuntu) utilise `unattended-upgrades`, actif par défaut (`/etc/apt/apt.conf.d/20auto-upgrades` : mises à jour de sécurité chaque jour). Ajout dans `/etc/apt/apt.conf.d/52splat-auto-reboot` :

```
Unattended-Upgrade::Automatic-Reboot "true";
Unattended-Upgrade::Automatic-Reboot-WithUsers "true";
Unattended-Upgrade::Automatic-Reboot-Time "04:30";
Unattended-Upgrade::Remove-Unused-Kernel-Packages "true";
Unattended-Upgrade::Remove-Unused-Dependencies "true";
```

Redémarrage seulement si une mise à jour l'exige (`/var/run/reboot-required`), à 04:30, après la sauvegarde de 03:30. Docker démarre au boot et les services ont `restart: unless-stopped` : la pile repart seule. Vérifier : `apt-config dump | grep Automatic-Reboot` ; journal : `/var/log/unattended-upgrades/`.
