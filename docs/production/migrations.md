# Migrations en production

Règle (SPEC.md §15) : les migrations sont une **étape explicite du déploiement**, exécutée **une fois**, **avant** le redémarrage des services, et chaque migration doit permettre de **revenir au code précédent sans restaurer la base**.

Les migrations SQL sont dans `crates/db/migrations/`, embarquées par `sqlx::migrate!` (`splat_db::MIGRATOR`) et appliquées par le binaire `migrate` (`crates/db/src/bin/migrate.rs`). `sqlx` les consigne dans la table `_sqlx_migrations`.

## Quand

Étape « migrer » du déploiement, après la publication des images et avant `docker compose up -d` :

```sh
docker compose -f docker-compose.prod.yml run --rm migrate
```

Si la commande échoue, le déploiement s'arrête **sans** redémarrer les services : l'ancien code continue de tourner sur l'ancien schéma. Relancer `migrate` est sans danger (idempotent ; `sqlx` pose un verrou consultatif pendant l'exécution).

## Qui

Uniquement le pipeline de déploiement (#38), ou un humain qui suit la procédure de #41. **Aucun service applicatif** (`web`, `bot`, `worker`) n'appelle `MIGRATOR.run` ni `sqlx::migrate` : deux processus qui migrent en même temps (deux répliques, un redémarrage pendant un déploiement) risquent un état partiel ou une migration longue qui bloque le démarrage. Un test de `crates/db` (`tests/no_startup_migration.rs`) fait échouer la CI si ces services référencent l'une de ces API.

## Expand/contract

Une migration ne supprime ni ne renomme une colonne ou une table encore lue par le code actuellement déployé.

- Ajout : colonne ou table nouvelle, ignorée par l'ancien code. Une colonne `NOT NULL` ajoutée porte une valeur par défaut ou est remplie dans la même migration.
- Suppression ou renommage : deux livraisons. (1) Le code cesse d'utiliser la colonne ; (2) une migration ultérieure la supprime.

Contrôle CI : `scripts/check-migrations-expand.sh` (étape du job `ci`) examine les migrations **ajoutées** par la PR et échoue si l'une contient `DROP TABLE`, `DROP COLUMN`, `RENAME COLUMN`, `RENAME TO`, `ALTER COLUMN … TYPE` ou `SET NOT NULL` (casse ignorée). Pour la livraison (2) d'une suppression, ajouter dans le fichier une ligne justifiant :

```sql
-- contract: la colonne foo n'est plus lue depuis la version X (livraison 1, #NNN)
```

## Retour en arrière

On revient au code précédent (images précédentes) ; on ne « dé-migre » pas. Grâce à expand/contract, l'ancien code fonctionne sur le nouveau schéma. Restaurer une sauvegarde est réservé à la perte de données (`docs/production/sauvegarde.md`, #37).

## Vérification

Après migration, le nombre de lignes de `_sqlx_migrations` avec `success = true` égale le nombre de migrations embarquées (`splat_db::MIGRATOR.iter().count()`, donc le nombre de fichiers de `crates/db/migrations/`) :

```sql
select count(*) from _sqlx_migrations where success;
```

#40 expose cet écart dans `/healthz`. Le test de fumée `scripts/docker-smoke-migrate.sh` (job CI `docker`) vérifie cette égalité sur l'image `migrate`.

## Reprise des données (`etl`)

L'image `migrate` embarque aussi `etl` (`crates/legacy-import`), le binaire ponctuel de reprise de l'ancienne plateforme (#46), joué pendant la bascule (#41) : même image, même commit que le déploiement, `DATABASE_URL` déjà composée, réseau `data`. Le `CMD` reste `migrate` ; `etl` s'appelle explicitement :

```sh
docker compose -f docker-compose.prod.yml --env-file .env --env-file deploy.env run --rm --no-deps \
  --user "$(id -u):$(id -g)" -v "$BASCULE_DIR":/bascule -e LEGACY_DATABASE_URL \
  migrate etl dry-run --decisions /bascule/decisions.json --out /bascule/etl/dry-run
```

Les sous-commandes `import` et `report` s'appellent de la même façon (`etl` sans argument affiche l'usage et sort en code 2).

- `LEGACY_DATABASE_URL` est exportée dans le shell de l'opérateur (jamais dans `.env`, jamais en clair dans la commande) et pointe vers une **copie jetable** de l'ancienne base, démarrée sur le réseau `league_data`. **Jamais** vers la base en service (#54).
- `BASCULE_DIR` : dossier de travail de l'opérateur, hors dépôt et hors de tout volume Docker, car `--out` reçoit des données personnelles. `--user` est nécessaire : l'image tourne en `app` (uid 10001), qui ne peut pas lire un dossier en `0700`.
- `--no-deps` : `postgres` tourne déjà ; `run` ne doit ni le recréer ni attendre un autre service.
