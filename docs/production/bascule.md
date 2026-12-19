# Bascule vers la nouvelle pile et retour arrière

> [!CAUTION]
> **Brouillon, non approuvé : ne pas exécuter.**
> Ce document sera finalisé après la recette #95, le déploiement #204 et la répétition de reprise #207, puis relu et
> approuvé par un humain (#41). Son exécution est une opération humaine (#43), jamais lancée par un agent. Les passages
> `> À confirmer après #NNN : …` dépendent de tickets encore ouverts.

Remplacement de l'ancienne plateforme de la ligue (Traefik, API, front, bot historique) par la pile de ce dépôt (projet
Compose `league`, Caddy), sur le même serveur, pendant une fenêtre de maintenance ; et retour à l'ancienne pile si un
critère d'abandon est atteint.

Faits qui contraignent la procédure (détail dans #41) :

- Mêmes adresses, **DNS inchangés** : la bascule change le processus qui écoute sur 80/443. Traefik et Caddy ne peuvent
  pas écouter en même temps : fenêtre de maintenance, pas de bascule progressive.
- Aucune saison en cours : la date de la fenêtre est libre.
- Certificats **réémis** par Caddy (volume `caddy_data`) ; le volume de certificats de Traefik n'est pas touché et sert au
  retour arrière (`docs/production/caddy.md`).
- L'ancien bot et le nouveau partagent **la même application Discord** : jamais les deux en même temps. L'ancien enregistre
  ses commandes **en global** à chaque démarrage, le nouveau **par serveur** (`register-commands`).
- Les quatre dépôts de l'ancienne plateforme relancent `docker compose up -d` sur l'ancienne pile à chaque push sur leur
  `main` : leurs workflows de déploiement sont désactivés **pendant la fenêtre** (étape 4).
- La procédure ne s'appuie sur **aucune** sauvegarde existante de l'ancienne base : elle fait la sienne (étape 3).

## 0. Conventions

Toutes les commandes s'exécutent **sur le serveur**, dans un shell de l'opérateur, sauf mention « poste de l'opérateur ».
Aucune valeur réelle ici : chaque nom propre au serveur est une variable, renseignée au début de la fenêtre et jamais
versionnée.

```sh
# Nouvelle pile : répertoire de déploiement (valeur du secret APP_DEPLOY_PATH, #206).
APP_DIR=...
# Ancienne pile : répertoire et noms de services (repérés avant J-7, voir prérequis).
ANCIEN_DIR=...
ANCIEN_SVC_APP="..."        # services qui écrivent : ancien bot, ancienne API, ancien front
ANCIEN_SVC_PROXY=...        # Traefik
ANCIEN_SVC_DB=...           # ancienne base PostgreSQL
ANCIEN_SVC_KUMA=...         # ancienne instance Uptime Kuma
ANCIEN_KUMA_VOLUME=...      # volume Docker de l'ancienne instance Uptime Kuma (#42)
# Dossier de travail de la fenêtre : hors de tout volume Docker et de tout dépôt, sur le serveur.
BASCULE_DIR=...
# Fichier de décisions de la reprise validé par la répétition finale (#54), copié dans BASCULE_DIR.
DECISIONS="$BASCULE_DIR/decisions.json"
# GitHub : organisation et les quatre dépôts de l'ancienne plateforme, avec le nom du workflow de déploiement de chacun.
GH_ORG=...
ANCIENS_DEPOTS="... ... ... ..."
ANCIEN_WORKFLOW=...         # si le nom diffère d'un dépôt à l'autre : une commande par dépôt
# Commit attendu en production : celui recetté par #95 (ou son écart relu).
COMMIT_ATTENDU=...

# Raccourcis.
cd "$APP_DIR"
DC="docker compose -f docker-compose.prod.yml --env-file .env --env-file deploy.env"
ADC="docker compose --project-directory $ANCIEN_DIR"
# Valeurs non secrètes lues dans le .env de la nouvelle pile (jamais les secrets).
eval "$(grep -E '^(SITE_DOMAIN|LEGACY_API_DOMAIN|MONITORING_DOMAIN|DISCORD_GUILD_ID)=' .env)"
# Image PostgreSQL déjà présente sur le serveur (épinglée dans docker-compose.prod.yml), pour les conteneurs utilitaires.
PG_IMAGE=$($DC config --images | grep postgres)
```

> À confirmer après #204 : nom exact du fichier écrit par le CD (`deploy.env`, contenant `APP_VERSION`, `APP_COMMIT`,
> `IMAGE_PREFIX`) et commande de déploiement réelle (`workflow_dispatch` de `.github/workflows/cd.yml`, script
> `deploy/remote-deploy.sh`). `$DC` reprend la ligne de lancement en tête de `docker-compose.prod.yml`.

> À confirmer en repérage (J-7) : l'ancienne pile se pilote bien par `docker compose` depuis `$ANCIEN_DIR` sans option
> (`-f`, `-p`, `--env-file`) ; sinon compléter `ADC` **sans modifier ses fichiers**.

Chaque étape de la fenêtre indique : la commande, le **résultat attendu** (à constater et cocher par le relecteur), une
**durée indicative**, et le **critère d'abandon** (§3, `A1` à `A9`) qu'un échec déclenche.

> À confirmer après #95 et #207 / #54 : toutes les durées indicatives de ce document sont des estimations ; les remplacer
> par les durées mesurées (déploiement et recette pour les étapes 8 à 11, répétition de la reprise pour l'étape 5).

## 1. Prérequis (J-7 à J-1)

À cocher dans le ticket d'exécution #43 (sans aucune valeur). Un prérequis non coché reporte la fenêtre.

### Plateforme

- [ ] Tous les tickets d'implémentation de #29 fermés ; #204 fermé (job de déploiement, retour arrière par `ref`).
- [ ] Dernier déploiement vert sur le commit `$COMMIT_ATTENDU` ; `web` démarré, `bot`, `caddy`, `uptime-kuma` **non**
      démarrés, `postgres` migré :

      ```sh
      $DC ps --format '{{.Service}} {{.State}} {{.Health}}'   # web running healthy, postgres running healthy, backup running ; ni bot, ni caddy, ni uptime-kuma
      curl -fsS http://127.0.0.1:3000/healthz               # "status":"ok", "commit":"$COMMIT_ATTENDU", "pending":0
      ```

- [ ] `COMPOSE_PROFILES` vide dans `$APP_DIR/.env` ; toutes les autres valeurs du `.env` en place
      (`docs/production/variables.md`), dont `UPTIME_KUMA_PUSH_URL` reprise de la sonde push du bot de l'ancienne
      instance, au format `http://uptime-kuma:3001/api/push/<jeton>?status=up` (`docs/production/supervision.md`).
- [ ] `ACME_CA` **absente** du `.env` (ni vide, ni valeur de test : `docs/production/caddy.md`).
- [ ] **Base de la nouvelle pile vide**, hors la ligne `organizations` : aucune connexion au site de production avant la
      reprise. `etl import` refuse une base qui contient un utilisateur (`TARGET_NOT_EMPTY`), et une connexion Discord en
      crée un (`upsert_discord_user`).

      ```sh
      $DC exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB" -tAc "select (select count(*) from users), (select count(*) from organizations)"'
      # attendu : 0|1
      ```

- [ ] Aucune fusion sur `main` de ce dépôt prévue pendant la fenêtre (un push relance le déploiement).

> À confirmer après #204 : moyen de geler le déploiement de ce dépôt pendant la fenêtre (variable `DEPLOY_ENABLED`,
> désactivation du workflow, ou simple consigne).

### Parité et recette

- [ ] Parité fonctionnelle atteinte (#44, option C) : #55 fermé, chaque écart de #55 §2 livré ou abandonné et consigné.
- [ ] Recette #95 **fermée** sans anomalie bloquante ouverte ; le commit recetté est `$COMMIT_ATTENDU`, ou l'écart entre
      les deux est relu (`git log <recetté>..$COMMIT_ATTENDU`).
- [ ] Tâches planifiées en place (#56 : elles tournent dans le bot) et visibles par la supervision (heartbeat du bot, #40).

> À confirmer après #95 : anomalies relevées en recette et leur traitement ; commit recetté.

### Discord (actions humaines de #42)

- [ ] Portail Discord, application de production : redirect URI `https://<SITE_DOMAIN>/auth/discord/callback` ajoutée
      **sans retirer** l'ancienne ; scope `guilds.members.read` autorisé.
- [ ] Ligne `organizations` de production insérée à la main après la première migration : id du serveur Discord de la
      ligue (`discord_guild_id` = `DISCORD_GUILD_ID` du `.env`), `admin_role_id`, `staff_role_id`, `staff_channel_id`,
      `timezone`. C'est elle qui porte les réglages de l'organisation (#69) avant la reprise : `etl import` la réutilise
      (même `discord_guild_id`) et ne la modifie pas. Le back-office `/admin/organisation` n'est utilisable qu'après la
      bascule (étape 11).
- [ ] Nom exact du volume Uptime Kuma de l'ancienne pile repéré (`$ANCIEN_KUMA_VOLUME`), et version de l'ancienne instance
      relevée : elle doit être une version 1.x, la nouvelle pile servant `louislam/uptime-kuma:1`.
- [ ] Le bot de production a sur le serveur de la ligue les permissions listées dans `crates/bot/README.md` :
      Gérer les salons, Voir les salons, Envoyer des messages, Envoyer des messages dans les fils, Créer des fils privés,
      Épingler des messages (total du README : `permissions=2252143411072016`), portée `applications.commands`, intent
      `GUILDS`.

> À confirmer après #95 : total de permissions effectivement nécessaire face à un vrai serveur Discord (épinglage, fils
> privés et invitations n'avaient jamais été exercés hors tests).

### Reprise des données

- [ ] Répétition n°1 (#207) faite : fichier de décisions produit, import en code 0, rapport sans `NON_EXPLIQUE`.
- [ ] Répétition finale (#54) faite sur une copie de **moins de 7 jours** avant la date de la fenêtre, **avec le même
      fichier de décisions** ; seuls les cas `stale` / `missing` ont été soumis au propriétaire ; fichier de décisions
      validé (code 0) et copié dans `$DECISIONS` ; `comptages.json` de la répétition conservé dans `$BASCULE_DIR` comme
      référence de l'étape 5.
- [ ] `etl` (binaire de `crates/legacy-import`, commit `$COMMIT_ATTENDU`) disponible sur le serveur dans `$BASCULE_DIR`,
      exécutable dans l'image `migrate` de la nouvelle pile (Debian bookworm). Proposition, sur le poste de l'opérateur :

      ```sh
      # poste de l'opérateur, checkout de $COMMIT_ATTENDU
      docker run --rm -v "$PWD":/src -w /src -e SQLX_OFFLINE=true docker.io/library/rust:1-slim-bookworm \
        cargo build --release --locked --bin etl
      # puis copie de target/release/etl dans $BASCULE_DIR sur le serveur
      ```

> À confirmer après #207 / #54 : méthode d'exécution d'`etl` réellement utilisée en répétition (le binaire n'est dans
> aucune image publiée) ; durées mesurées de `dry-run`, `import` et `report` ; comptes de contrôle de référence (lignes
> par table de `comptages.json`) ; emplacement d'archivage hors dépôt des fichiers de décisions et de rapport.

### Organisation

- [ ] `$BASCULE_DIR` créé, hors de tout volume Docker, droits restreints, espace disque suffisant pour un dump de
      l'ancienne base et une archive Uptime Kuma : `install -d -m 0700 "$BASCULE_DIR" && df -h "$BASCULE_DIR"`.
- [ ] Repérage de l'ancienne pile fait (variables du §0) ; version et nombre de migrations de l'ancienne API relevés pour
      le contrôle du retour arrière : `curl -fsS https://<LEGACY_API_DOMAIN>/api/health > "$BASCULE_DIR/ancienne-api-health.json"`.
- [ ] Noms des workflows de déploiement des quatre anciens dépôts relevés, et droit de les désactiver vérifié :
      `gh workflow list -R "$GH_ORG/<dépôt>" --all`.
- [ ] Opérateur et relecteur nommés ; propriétaire joignable pendant toute la fenêtre (décisions `stale` / `missing`,
      point de non-retour, §4) ; durée maximale de fenêtre fixée (proposition : **90 min**).
- [ ] Fenêtre annoncée sur le Discord de la ligue (date, heure, durée maximale, site et bot indisponibles).

## 2. Fenêtre de bascule

Heure de début notée par le relecteur : `T0`. Fin au plus tard : `T0 + durée maximale` (critère `A9`).

### Étape 1 — Annonce de début de maintenance (2 min)

Message dans le salon d'annonces de la ligue : maintenance commencée, fin prévue au plus tard à `T0 + durée maximale`.

- **Attendu** : message publié.
- **Échec** : sans objet.

### Étape 2 — Gel des écritures de l'ancienne pile (3 min)

```sh
$ADC stop $ANCIEN_SVC_APP
$ADC ps
```

`stop`, **jamais `down`** : conteneurs, réseaux et volumes restent, le retour arrière les relance tels quels. Traefik,
l'ancienne base et l'ancienne instance Uptime Kuma restent démarrés.

- **Attendu** : ancien bot, ancienne API, ancien front `exited` ; `$ANCIEN_SVC_PROXY`, `$ANCIEN_SVC_DB`,
  `$ANCIEN_SVC_KUMA` `running`. Le site public affiche une erreur (attendu pendant la fenêtre).
- **Échec** (un service refuse de s'arrêter) : `A9` si la durée maximale est menacée, sinon diagnostiquer.

### Étape 3 — Sauvegarde préalable de l'ancienne base et d'Uptime Kuma (10 min)

```sh
cd "$BASCULE_DIR"
# Dump au format custom, par le client du conteneur (même version que le serveur). Variables POSTGRES_* de ce conteneur.
$ADC exec -T "$ANCIEN_SVC_DB" sh -c 'pg_dump --format=custom -U "$POSTGRES_USER" "$POSTGRES_DB"' > ancienne-base.dump
sha256sum ancienne-base.dump > ancienne-base.dump.sha256
# Contrôle de lisibilité, par le même conteneur.
$ADC exec -T "$ANCIEN_SVC_DB" pg_restore --list < ancienne-base.dump | tail -n 3

# Archive du volume Uptime Kuma de l'ancienne pile (copie à chaud, filet de sécurité ; la copie de l'étape 7 se fait à froid).
docker run --rm -v "$ANCIEN_KUMA_VOLUME":/from:ro -v "$BASCULE_DIR":/out --entrypoint tar "$PG_IMAGE" \
  czf /out/uptime-kuma-ancien.tgz -C /from .
sha256sum uptime-kuma-ancien.tgz > uptime-kuma-ancien.tgz.sha256
tar tzf uptime-kuma-ancien.tgz | grep -c . ; tar tzf uptime-kuma-ancien.tgz | grep -m1 'kuma.db'
cd "$APP_DIR"
```

- **Attendu** : `ancienne-base.dump` non vide ; `pg_restore --list` liste des entrées sans erreur (code 0) ;
  `uptime-kuma-ancien.tgz` contient `kuma.db` ; deux fichiers `.sha256`. **Aucune étape suivante sans ces deux fichiers
  vérifiés.**
- **Échec** : `A1` — on **n'arrête pas Traefik** : relancer l'ancienne pile (`$ADC start $ANCIEN_SVC_APP`), annoncer.

> À confirmer en repérage (J-7) : le conteneur de l'ancienne base expose bien `POSTGRES_USER` / `POSTGRES_DB` (image
> officielle) ; sinon adapter la commande `pg_dump`. Vérifier aussi que sa version majeure n'excède pas 17 (restauration
> dans l'image de la nouvelle pile à l'étape 5).

### Étape 4 — Désactivation des workflows de déploiement des quatre anciens dépôts (3 min)

Depuis le poste de l'opérateur (ou le serveur, si `gh` y est authentifié) :

```sh
for depot in $ANCIENS_DEPOTS; do
  gh workflow disable "$ANCIEN_WORKFLOW" -R "$GH_ORG/$depot"
  gh workflow list -R "$GH_ORG/$depot" --all
done
```

- **Attendu** : pour chacun des quatre dépôts, le workflow de déploiement est à l'état `disabled_manually`.
- **Échec** (droit manquant, dépôt introuvable) : sans désactivation, un push relancerait Traefik après la bascule. Ne pas
  poursuivre au-delà de l'étape 5 tant que les quatre ne sont pas désactivés ; `A9` si la durée maximale est menacée.

### Étape 5 — Reprise des données (durée : à mesurer, voir encadré)

Même procédure que la répétition finale #54, sur le dump de l'étape 3, **avec le même fichier de décisions**. Jamais
`LEGACY_DATABASE_URL` sur l'ancienne base en service : le dump est restauré dans une instance jetable, sur le réseau
interne de la nouvelle pile (`league_data`).

```sh
# 5.1 Copie jetable de l'ancienne base (mot de passe éphémère, jamais écrit sur disque).
LEGACY_PW=$(openssl rand -hex 16)
docker run -d --name bascule-legacy --network league_data \
  -e POSTGRES_PASSWORD="$LEGACY_PW" -e POSTGRES_DB=legacy "$PG_IMAGE"
until docker exec bascule-legacy pg_isready -h 127.0.0.1 -U postgres -d legacy; do sleep 2; done
docker exec -i bascule-legacy pg_restore --no-owner --no-privileges -U postgres -d legacy < "$BASCULE_DIR/ancienne-base.dump"
export LEGACY_DATABASE_URL="postgres://postgres:$LEGACY_PW@bascule-legacy:5432/legacy"

# 5.2 Dossier de sortie hors dépôt.
install -d -m 0700 "$BASCULE_DIR/etl"

# 5.3 etl dans l'image migrate : DATABASE_URL (nouvelle base) y est déjà composée, réseau data.
# --user : l'utilisateur de l'opérateur, propriétaire de BASCULE_DIR (0700), au lieu de celui de l'image.
ETL="$DC run --rm --no-deps --user $(id -u):$(id -g) -v $BASCULE_DIR:/bascule -e LEGACY_DATABASE_URL --entrypoint /bascule/etl migrate"

# À blanc avec le fichier de décisions : code 0 attendu.
$ETL dry-run --decisions /bascule/decisions.json --out /bascule/etl/dry-run; echo "code $?"

# Import en une transaction : code 0 attendu. L'organisation existante (même guild id) est réutilisée.
$ETL import --decisions /bascule/decisions.json --out /bascule/etl/import \
  --guild-id "$DISCORD_GUILD_ID" --organization-name "<nom de l'organisation>" --league-name "<nom de la ligue>"; echo "code $?"

# Rapport des classements : code 0 attendu (aucun NON_EXPLIQUE, aucun classement incalculable).
$ETL report --decisions /bascule/decisions.json --correspondance /bascule/etl/import/correspondance.csv \
  --out /bascule/etl/report; echo "code $?"

# 5.4 Comptes de contrôle : comparaison avec ceux de la répétition finale.
diff <(jq -S . "$BASCULE_DIR/comptages-repetition.json") <(jq -S . "$BASCULE_DIR/etl/import/comptages.json")

# 5.5 Point de sauvegarde de la nouvelle base après reprise, puis nettoyage de la copie jetable.
$DC exec backup backup.sh
docker rm -f bascule-legacy; unset LEGACY_PW LEGACY_DATABASE_URL
```

- **Attendu** :
  - `dry-run` : code 0. Code 1 = cas `stale` ou `missing` (ancienne donnée modifiée depuis la répétition finale) : **les
    remonter au propriétaire avant de continuer** ; il complète le fichier de décisions, on relance `dry-run` jusqu'au
    code 0. Code 2 : erreur.
  - `import` : code 0, `comptages.json` écrit ; code 1 = ROLLBACK (rien n'est écrit), code 2 = précondition
    (`MIGRATIONS_NOT_APPLIED`, `TARGET_NOT_EMPTY`, `DECISIONS_INCOMPLETE`…).
  - `report` : code 0, `classements.md` écrit.
  - comptes de contrôle identiques à ceux de la répétition finale, aux écarts près expliqués par des décisions nouvelles
    de cette fenêtre.
  - `backup.sh` : `OK` dans `$DC logs backup`.
- **Échec** : `A2` (code non nul d'`import` ou de `report`, comptes faux, décision du propriétaire impossible dans la
  fenêtre). La nouvelle base n'a rien reçu si `import` a échoué (transaction) ; Traefik n'est pas encore arrêté : relancer
  l'ancienne pile suffit (§4, étapes 2 à 5).

> À confirmer après #207 / #54 : durée réelle de l'étape (restauration, `dry-run`, `import`, `report`) ; comptes de
> contrôle de référence ; méthode d'exécution d'`etl` (le montage du binaire dans l'image `migrate` est une proposition) ;
> valeurs des options `--organization-name` et `--league-name` (sans effet sur le nom de l'organisation si la ligne
> `organizations` existe déjà) ; nom du fichier de comptes de la répétition finale (`comptages-repetition.json` ici).

### Étape 6 — Arrêt de Traefik et de l'ancienne instance Uptime Kuma (2 min)

```sh
$ADC stop "$ANCIEN_SVC_PROXY" "$ANCIEN_SVC_KUMA"
ss -ltnp '( sport = :80 or sport = :443 )'
```

`stop`, pas `down` : le volume de certificats de Traefik et celui d'Uptime Kuma restent intacts.

- **Attendu** : plus aucun processus en écoute sur 80 et 443.
- **Échec** (port encore occupé) : identifier le processus ; ne pas démarrer Caddy tant que 80/443 ne sont pas libres.
  `A9` si la durée maximale est menacée.

### Étape 7 — Copie des données d'Uptime Kuma vers la nouvelle pile (3 min)

Copie à froid (ancienne instance arrêtée), jamais partagée : l'ancien volume reste intact pour le retour arrière.

```sh
$DC create uptime-kuma          # crée le volume league_uptime_kuma_data sans démarrer le service
docker run --rm -v "$ANCIEN_KUMA_VOLUME":/from:ro -v league_uptime_kuma_data:/to --entrypoint sh "$PG_IMAGE" \
  -c 'cp -a /from/. /to/ && ls -la /to'
```

- **Attendu** : `kuma.db` présent dans `league_uptime_kuma_data`, tailles identiques à la source.
- **Échec** : réessayer depuis l'archive de l'étape 3 ; sinon poursuivre sans supervision reprise et le consigner (aucun
  critère d'abandon : la supervision n'est pas une condition de la bascule).

> À confirmer en recette ou en répétition : `docker compose create` d'un service du profil `live` crée bien le volume
> nommé sans démarrer le conteneur ; à défaut, `docker volume create league_uptime_kuma_data` (Compose l'adopte s'il porte
> le bon nom, avec un avertissement).

### Étape 8 — Activation du profil `live`, démarrage de Caddy et d'Uptime Kuma (2 min)

```sh
sed -i 's/^COMPOSE_PROFILES=.*/COMPOSE_PROFILES=live/' .env
grep '^COMPOSE_PROFILES=' .env
$DC up -d caddy uptime-kuma     # le bot attend l'étape 10
$DC ps caddy uptime-kuma
```

Heure notée : `T8` (point de départ des critères `A3` et `A4`).

- **Attendu** : `COMPOSE_PROFILES=live` ; `caddy` et `uptime-kuma` `running` ; `bot` **non** démarré.
- **Échec** (Caddy ne démarre pas : port occupé, Caddyfile) : `$DC logs caddy` ; `A3` passé 15 min.

### Étape 9 — Certificats et routage (5 à 15 min)

```sh
$DC logs caddy | grep -E 'certificate obtained successfully|error'
curl -sS -o /dev/null -w '%{http_code}\n' "https://$SITE_DOMAIN/"
echo | openssl s_client -connect "$SITE_DOMAIN:443" -servername "$SITE_DOMAIN" 2>/dev/null | openssl x509 -noout -issuer -dates
curl -sS -o /dev/null -w '%{http_code} %{redirect_url}\n' "http://$SITE_DOMAIN/"
curl -sS -o /dev/null -w '%{http_code} %{redirect_url}\n' "https://$LEGACY_API_DOMAIN/api/health"
curl -sS -o /dev/null -w '%{http_code}\n' "https://$MONITORING_DOMAIN/"
```

- **Attendu** :
  - un `certificate obtained successfully` par nom (`SITE_DOMAIN`, `LEGACY_API_DOMAIN`, `MONITORING_DOMAIN`), sans erreur
    ACME ;
  - le site répond `200` ; certificat émis par Let's Encrypt, `notBefore` du jour ;
  - `http://` répond une redirection (`308`) vers `https://<SITE_DOMAIN>/` ;
  - l'ancien domaine d'API répond `308` vers `https://<SITE_DOMAIN>/api/health` (chemin conservé) ;
  - le domaine de supervision répond (`200` ou `302` vers la page de connexion d'Uptime Kuma).
- **Échec** : aucun certificat 15 min après `T8` → `A3` (ne **jamais** supprimer `caddy_data` avant une nouvelle
  tentative : limites de Let's Encrypt, `docs/production/caddy.md`).

### Étape 10 — Commandes slash et démarrage du bot (5 min)

L'ancien bot est arrêté depuis l'étape 2. On vide d'abord les commandes **globales** qu'il avait enregistrées, puis on
enregistre celles du nouveau bot **sur le serveur de la ligue**, puis on démarre le bot. `register-commands` est embarqué
dans l'image `bot` ; le service `bot` ne reçoit pas `DISCORD_GUILD_ID` du fichier Compose, elle est passée à la commande.

```sh
$DC run --rm --no-deps bot register-commands --clear-global
$DC run --rm --no-deps -e DISCORD_GUILD_ID="$DISCORD_GUILD_ID" bot register-commands
$DC up -d bot
$DC logs --tail 50 bot
```

- **Attendu** :
  - première commande : `Commandes globales remplacées par une liste vide.` ;
  - deuxième : `Commandes du serveur <id> remplacées par : /statut, /inscription, /pseudo, /equipe, /classement.` ;
  - bot `running`, connecté (journal sans erreur, heartbeat reçu par Uptime Kuma) ;
  - dans Discord (client redémarré pour vider le cache), le serveur de la ligue propose **exactement** ces cinq
    commandes, et **aucune** de l'ancien bot ;
  - `/statut` répond `Organisation : <nom>` et `Version du bot : <version déployée>`.
- **Échec** : commandes de l'ancien bot encore visibles 10 min après `--clear-global`, ou bot qui ne se connecte pas →
  `A6`.

Liste des commandes vérifiée dans le code au commit de rédaction de ce brouillon : `splat_bot::commands()`
(`crates/bot/src/lib.rs`) enregistre `/statut`, `/inscription`, `/pseudo`, `/equipe`, `/classement` ; options
`--clear-global` et `--clear-guild`, exclusives (`splat_bot::parse_mode`). Elle coïncide avec celle de #41.

> À confirmer après #204 : relire `splat_bot::commands()` au commit `$COMMIT_ATTENDU` et mettre à jour la liste attendue
> si elle a changé.

### Étape 11 — Tests de fumée et liste de parité, en lecture seule (15 min)

Aucune saison n'est créée en production pendant la fenêtre : les parcours d'écriture (inscription, match, report,
pick/ban) sont prouvés par la recette #95.

```sh
curl -fsS "https://$SITE_DOMAIN/healthz"
$DC ps
```

- [ ] `/healthz` : `"status":"ok"`, `"commit":"$COMMIT_ATTENDU"`, `"database":"ok"`, `"pending":0` (critère `A4` passé
      10 min après `T8`).
- [ ] Pages publiques (#72, #73) : accueil, liste des saisons, une division importée (classement et calendrier), un match
      importé, une équipe, un joueur ; classements d'un échantillon de divisions identiques à `classements.md` de
      l'étape 5 (#53).
- [ ] Connexion Discord d'un compte joueur ; `/moi` ; pseudo en jeu affiché ou déclarable (#74).
- [ ] Connexion Discord du compte staff (échec → `A5`) : `/admin` et `/admin/a-traiter` (#80).
- [ ] Compte admin : `/admin/organisation` affiche les réglages de la ligne `organizations` (rôles, salon staff, fuseau),
      `/admin/saisons` liste les saisons importées (#69).
- [ ] Bot : `/classement` et `/equipe` répondent (message « aucune saison en cours » attendu) ; `/pseudo` refuse un
      format invalide (#85).
- [ ] Tâches planifiées : la boucle tourne sans action due (journal du bot, heartbeat vert, #40).
- [ ] Aucune catégorie ni aucun fil créés sur le serveur de la ligue pour les divisions importées des saisons terminées.

> À confirmer après #95 : formulations exactes des réponses attendues (« aucune saison en cours », refus de `/pseudo`) et
> éventuelles anomalies connues à ignorer.

- **Échec** : un test de la liste en échec → `A7`. Attention : la première connexion d'un utilisateur est une écriture
  dans la nouvelle base (§4, point de non-retour).

### Étape 12 — Supervision (5 min)

Dans l'interface d'Uptime Kuma (`https://<MONITORING_DOMAIN>`), selon `docs/production/supervision.md` :

- [ ] sondes de la nouvelle pile créées ou repointées et actives : Site, Santé applicative, PostgreSQL, Bot (même sonde
      push), Sauvegarde ;
- [ ] sondes de l'ancienne pile **en pause** (pas supprimées) : Front, API `/api/health`, Conteneurs Docker ;
- [ ] page de statut publique : Site, Santé applicative, Bot.

- **Attendu** : toutes les sondes actives au vert (la sonde Sauvegarde attend le dump de la nuit, ou celui de l'étape 5).
- **Échec** : consigné, sans critère d'abandon (la supervision n'est pas une condition de la bascule).

### Étape 13 — Annonce de fin de maintenance (2 min)

Message dans le salon d'annonces : site et bot rétablis, liste des nouvelles commandes, lien du site. Heure de fin notée.

## 3. Critères d'abandon

N'importe lequel déclenche le retour arrière (§4). Le relecteur tient l'horloge.

| Code | Critère | Étape | Retour arrière |
|---|---|---|---|
| `A1` | Sauvegarde préalable absente ou invalide (dump, `pg_restore --list`, archive Uptime Kuma) | 3 | **Traefik n'est pas arrêté** : relancer seulement les services gelés (`$ADC start $ANCIEN_SVC_APP`), réactiver les workflows si l'étape 4 a été faite, annoncer |
| `A2` | Reprise en échec : `import` ou `report` en code non nul, comptes de contrôle faux, décision `stale` / `missing` du propriétaire impossible dans la fenêtre | 5 | §4 étapes 2 à 5 (Traefik encore démarré : seulement relancer les services gelés) |
| `A3` | Aucun certificat émis 15 min après `T8` (erreur ACME, limite de Let's Encrypt) | 8, 9 | §4 complet |
| `A4` | `/healthz` pas `ok` 10 min après `T8` | 9, 11 | §4 complet |
| `A5` | Connexion Discord impossible pour le compte staff | 11 | §4 complet |
| `A6` | Commandes de l'ancien bot encore visibles, ou nouveau bot non connecté | 10 | §4 complet |
| `A7` | Un test de fumée de la liste de parité en échec | 11 | §4 complet |
| `A8` | Un écart avec ce document découvert pendant la fenêtre (commande qui ne fait pas ce qui est écrit), si on ne peut pas revenir dans le document sans improviser (#43 : aucune étape hors du document) | toutes | selon l'étape atteinte |
| `A9` | Durée maximale de la fenêtre dépassée | toutes | selon l'étape atteinte |

## 4. Retour arrière vers l'ancienne pile

Durée indicative : 15 min. Commandes exactes, dans l'ordre ; ne sauter que les étapes que la fenêtre n'a pas atteintes.

### Étape R1 — Arrêt de la nouvelle pile et retrait de ses commandes

```sh
cd "$APP_DIR"
$DC stop bot
$DC run --rm --no-deps -e DISCORD_GUILD_ID="$DISCORD_GUILD_ID" bot register-commands --clear-guild
$DC stop caddy uptime-kuma web
sed -i 's/^COMPOSE_PROFILES=.*/COMPOSE_PROFILES=/' .env
grep '^COMPOSE_PROFILES=' .env
```

- **Attendu** : `Commandes du serveur <id> vidées.` ; `bot`, `caddy`, `uptime-kuma`, `web` `exited` ;
  `COMPOSE_PROFILES=` vide (sinon le prochain déploiement de ce dépôt relancerait Caddy contre Traefik) ; 80/443 libres
  (`ss -ltnp '( sport = :80 or sport = :443 )'`).
- `postgres` et `backup` restent démarrés ; la nouvelle base et `caddy_data` sont conservés (seconde tentative).

### Étape R2 — Redémarrage de l'ancienne pile

```sh
$ADC up -d
$ADC ps
```

Sans modifier aucun de ses fichiers. Traefik reprend 80/443 avec ses certificats existants ; l'ancien bot réenregistre
ses commandes globales à son démarrage.

- **Attendu** : tous les services de l'ancienne pile `running`.

### Étape R3 — Vérification

```sh
curl -sS -o /dev/null -w '%{http_code}\n' "https://$SITE_DOMAIN/"
curl -fsS "https://$LEGACY_API_DOMAIN/api/health"
cat "$BASCULE_DIR/ancienne-api-health.json"
```

- **Attendu** : site `200` ; `/api/health` avec la même version et le même nombre de migrations que le relevé d'avant la
  fenêtre ; ancien bot qui répond sur le serveur de la ligue ; ancienne instance Uptime Kuma au vert.

### Étape R4 — Réactivation des workflows des quatre anciens dépôts

```sh
for depot in $ANCIENS_DEPOTS; do
  gh workflow enable "$ANCIEN_WORKFLOW" -R "$GH_ORG/$depot"
  gh workflow list -R "$GH_ORG/$depot" --all
done
```

- **Attendu** : workflows `active`.

### Étape R5 — Annonce

Message : maintenance terminée, retour à l'ancienne plateforme, nouvelle tentative annoncée plus tard. Compte rendu dans
#43 avec le critère d'abandon déclenché ; tout écart du document → ticket de correction séparé.

### Seconde tentative

`caddy_data` est conservé (certificats déjà émis). Si la reprise de l'étape 5 avait réussi, la nouvelle base n'est plus
vide : avant une seconde tentative, la remettre à l'état « migrée, ligne `organizations` seule » (base recréée, `migrate`,
ligne réinsérée), dans une procédure relue à part.

> À confirmer après #204 / #207 : procédure exacte de remise à zéro de la nouvelle base entre deux tentatives.

### Point de non-retour sans perte

Tant que la nouvelle application n'a reçu **aucune écriture d'utilisateur**, le retour arrière ne perd rien : l'ancienne
base est gelée depuis l'étape 2 et n'a pas été modifiée. La première écriture d'utilisateur est la première connexion
Discord au nouveau site (étape 11) ou la première commande `/inscription` ou `/pseudo` du nouveau bot.

Après la réouverture (étape 13), un retour arrière **perd** ce qui a été saisi dans la nouvelle application (comptes,
pseudos, équipes, inscriptions) : aucune reprise inverse n'existe. Il est alors décidé par **le propriétaire de la ligue**,
sur proposition de l'opérateur, si l'un de ces critères est rempli :

- un défaut bloquant sans contournement empêche les joueurs ou le staff d'utiliser la plateforme (connexion, back-office,
  bot) et sa correction ne peut pas être déployée avant l'ouverture des inscriptions de la prochaine saison ;
- une perte ou une corruption de données importées est constatée (classements, historiques) ;
- un incident de sécurité.

La décision et la liste de ce qui sera perdu (comptes de lignes créées depuis la bascule) sont consignées dans #43 et
annoncées sur le Discord de la ligue avant le retour arrière.

> À confirmer par le propriétaire : décideur et critères ci-dessus.

## 5. Après la bascule

- L'ancienne pile reste **arrêtée mais présente** (conteneurs, volumes, `.env`, certificats Traefik), ainsi que
  `$BASCULE_DIR` (dump, archive Uptime Kuma), pendant une période de retour arrière (proposition : **30 jours**).
- Le lendemain : sonde Sauvegarde verte ; test de supervision de `docs/production/supervision.md` (arrêt de `web`,
  alertes, résolution).
- Archivage hors dépôt du fichier de décisions, de `correspondance.csv`, `comptages.json` et `classements.md`, à
  l'emplacement retenu par #54.
- Au terme de la période de retour arrière :
  - suppression de l'ancienne redirect URI dans le portail Discord ;
  - archivage des quatre dépôts de l'ancienne plateforme, retrait de ces dépôts de la liste des dépôts autorisés sur les
    secrets d'organisation ;
  - dernière sauvegarde de l'ancienne base **conservée hors serveur**, puis suppression de l'ancienne pile et de ses
    volumes, et de `$BASCULE_DIR` ;
  - `max-age` HSTS de Caddy passé à une valeur longue (`deploy/caddy/Caddyfile`, aujourd'hui `max-age=86400`), par une PR
    et un déploiement, puis `$DC exec caddy caddy reload --config /etc/caddy/Caddyfile`.
