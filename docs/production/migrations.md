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
