# Sauvegarde PostgreSQL

Sauvegarde quotidienne de la base (SPEC.md §14-§15), assurée par l'image `backup`
(`deploy/backup/`). **Noms de variables seulement** : aucune valeur dans le dépôt
(inventaire : `docs/production/variables.md`).

## Objectifs

- **RPO 24 h** : un dump par jour, à `30 3 * * *` (`TZ=Europe/Paris`).
- **RTO 30 min** : restauration d'un dump de ce volume en quelques minutes ; le reste est
  l'arrêt/redémarrage des services.
- **Rétention** : 7 dumps quotidiens + 4 hebdomadaires (le dump du dimanche est promu par
  lien physique `ln`, il survit à la rotation quotidienne).

## Fonctionnement

Un conteneur dédié exécute `crond` (client `pg_dump` 17, même version majeure que le serveur).
À chaque passage, `backup.sh` :

1. `pg_dump --format=custom --compress=6` vers un fichier temporaire ;
2. vérifie le dump (`pg_restore --list`) ; un dump invalide est déplacé dans `invalid/`, il ne
   compte pas dans la rétention, et l'échec est signalé ;
3. écrit l'empreinte SHA-256 à côté (`*.dump.sha256`) ;
4. applique la rotation ;
5. exécute `BACKUP_POST_HOOK` s'il est défini (voir « Limite connue ») ;
6. signale le résultat (`notify.sh`).

Emplacement : `${BACKUP_HOST_PATH}` sur le serveur, monté sur `/backups` dans le conteneur :

```
/backups/daily/    splat-AAAAMMJJTHHMMSS.dump + .sha256   (7)
/backups/weekly/   liens physiques des dumps du dimanche  (4)
/backups/invalid/  dumps ayant échoué à la vérification
```

Les fichiers appartiennent à root (crond exige root dans l'image).

## Variables

Connexion : **`DATABASE_URL`** (comme `migrate`, `web` et `bot`).

| Nom | Défaut | Rôle |
|---|---|---|
| `DATABASE_URL` | — (obligatoire) | base à sauvegarder ; contient le mot de passe (secret) |
| `TZ` | `Europe/Paris` | fuseau de `BACKUP_CRON` |
| `BACKUP_CRON` | `30 3 * * *` | horaire |
| `BACKUP_KEEP_DAILY` | `7` | dumps quotidiens conservés |
| `BACKUP_KEEP_WEEKLY` | `4` | dumps hebdomadaires conservés |
| `BACKUP_WEEKLY_DAY` | `7` | jour promu en hebdomadaire (1 = lundi … 7 = dimanche) |
| `BACKUP_COMPRESSION_LEVEL` | `6` | niveau de compression de `pg_dump` |
| `BACKUP_RUN_ON_START` | `0` | `1` : un dump au démarrage du conteneur |
| `BACKUP_UPTIME_KUMA_PUSH_URL` | vide | sonde push (secret : le jeton est dans l'URL) |
| `ALERT_DISCORD_WEBHOOK` | vide | webhook d'alerte (secret) |
| `BACKUP_POST_HOOK` | vide | commande shell lancée après un dump réussi, chemin du dump en `$1` |
| `BACKUP_HOST_PATH` | — | côté Compose : dossier de l'hôte monté sur `/backups` |

Alertes : si `BACKUP_UPTIME_KUMA_PUSH_URL` est défini, chaque succès envoie `status=up`,
chaque échec `status=down` avec le message ; le webhook Discord n'est appelé qu'en cas
d'échec. Vides, rien n'est envoyé et le script ne plante pas. Côté Uptime Kuma, régler
l'intervalle de la sonde à un peu plus de 24 h pour détecter un dump qui ne s'est pas lancé.

## Restauration

Tout se fait avec `restore.sh` dans le conteneur `backup` (`DATABASE_URL` y est déjà défini ;
le rôle doit pouvoir créer une base). Par défaut il restaure dans une **base neuve** et
refuse d'écraser quoi que ce soit.

```sh
docker compose exec backup restore.sh list              # dumps disponibles
docker compose exec backup restore.sh latest            # base neuve restore_AAAAMMJJ_HHMMSS
docker compose exec backup restore.sh splat-20260101T033000.dump -d controle
```

`restore.sh` vérifie l'empreinte et lit le dump avant toute écriture, refuse une base qui existe
déjà, et refuse la base de `DATABASE_URL` sans `--overwrite`.

### Restauration de contrôle (à faire régulièrement)

1. `restore.sh latest -d controle`.
2. Comparer des comptes : `psql … -d controle -c 'select count(*) from matches'` (et `_sqlx_migrations`).
3. `psql … -c 'DROP DATABASE controle'`.

La CI le fait à chaque PR (`deploy/backup/test-restore.sh`).

### Restauration de production après incident

1. Arrêter les services qui écrivent : `docker compose stop web bot`.
2. Recommandé si la base répond encore : en garder l'état actuel par un dump manuel (`docker compose exec backup backup.sh`).
3. Restaurer : `docker compose exec backup restore.sh latest --overwrite`, puis saisir le nom de
   la base pour confirmer. (Si la base est détruite : la recréer vide, ou restaurer en base neuve
   et pointer `DATABASE_URL` dessus.)
4. Vérifier les migrations : le dump contient `_sqlx_migrations`. Si le code déployé est plus récent
   que le dump, lancer l'étape `migrate` (`docs/production/migrations.md`) ; sinon redéployer la
   version correspondant au dump.
5. `docker compose start web bot`, puis vérifier le site et le bot.

### Restauration d'une seule table

Restaurer en base neuve, puis copier la table :

```sh
docker compose exec backup restore.sh latest -d controle
docker compose exec backup sh -c 'pg_dump --data-only --table=teams "${DATABASE_URL%/*}/controle" | psql "$DATABASE_URL"'
```

(Pour une table déjà remplie, vider ou filtrer d'abord ; relire les clés étrangères.) Puis
`DROP DATABASE controle`.

## Diagnostic d'un échec

- `docker compose logs backup` : chaque passage écrit `backup: dump …` puis `OK` ou `ÉCHEC : …`.
- « pg_dump a échoué » : base injoignable ou identifiants (`DATABASE_URL`), disque plein
  (`df -h ${BACKUP_HOST_PATH}`).
- « dump invalide » : voir `invalid/` ; relancer à la main `docker compose exec backup backup.sh`.
- Pas d'alerte du tout : le conteneur est arrêté ou la sonde Uptime Kuma n'a rien reçu en 24 h.
- Lancer un dump immédiat : `docker compose exec backup backup.sh`.

## Limite connue

**Les dumps restent sur le disque du serveur** : la perte du serveur emporte aussi les
sauvegardes. La copie hors serveur n'est pas livrée (destination non décidée, voir #29).
Le crochet `BACKUP_POST_HOOK` est prévu pour la brancher (ex. `rclone copyto "$1" distant:chemin/`)
sans modifier le script ; un échec du crochet est signalé mais le dump local est conservé.
