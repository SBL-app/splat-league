# Politique de merge

Ce document est la règle que suit le **Gate de merge** (agent Paperclip) pour décider si une
pull request part directement sur `main` ou si elle attend une relecture humaine.

Il est versionné ici exprès : pour changer le comportement du gate, modifiez ce fichier.
Le gate lit la version présente sur `main` au moment de sa décision.

## Préalables — aucun merge sans ça

Une PR n'est éligible au merge, automatique ou non, que si **tout** ce qui suit est vrai :

1. Le check `ci` est **vert** (typecheck, tests, migrations drizzle à jour).
2. L'agent **Relecteur** a publié sa revue sur la PR.
3. Le Relecteur n'a laissé **aucune remarque bloquante** non résolue.
4. La branche est à jour avec `main` et le merge est sans conflit.
5. La PR référence l'issue qu'elle ferme (`Closes #N`).

Si l'un de ces points manque, le gate ne décide pas : il le dit sur la PR et attend.

## Relecture humaine obligatoire

Même avec tous les préalables verts, la PR **doit** passer par une relecture humaine si elle
touche à l'un de ces domaines :

| Domaine | Ce que ça couvre concrètement |
|---|---|
| **Migrations de base** | `packages/db/migrations/**`, `packages/db/src/schema.ts` |
| **Secrets et config de prod** | `.env*`, variables d'environnement, `packages/db/src/crypto.ts` |
| **Infrastructure et déploiement** | `docker-compose*.yml`, `Dockerfile*`, `.github/workflows/**`, Caddy, scripts de déploiement et de sauvegarde |
| **Authentification Discord** | OAuth, sessions, permissions de rôles, token du bot |
| **Données Nintendo** | `session_token`, chiffrement, import SplatNet 3 (`packages/core/src/import/**`, `apps/worker/src/splatnet.ts`) |
| **Règles de classement et de points** | `packages/core/src/standings.ts`, `playoffs.ts`, `roster.ts`, `postpone.ts`, `schedule/**` |
| **Cette politique** | `docs/merge-policy.md` |

S'y ajoutent, indépendamment des fichiers touchés :

- une PR qui **supprime ou désactive des tests** ;
- une PR qui **ajoute une dépendance** de production ;
- une PR de plus de **400 lignes modifiées** hors lockfile, migrations et snapshots ;
- une PR qui n'est rattachée à **aucune issue** ;
- un **doute** du gate : en cas d'hésitation, c'est la relecture humaine.

Quand la relecture humaine est requise, le gate n'attend pas passivement : il poste une carte
de décision dans Paperclip avec le lien de la PR, la raison du renvoi, le résumé du Relecteur
et sa propre recommandation.

## Merge direct autorisé

Sinon — préalables verts, aucun domaine sensible touché, aucune des conditions ci-dessus — le
gate fusionne lui-même sur `main`.

- Méthode : **squash merge**, titre = titre de la PR, corps = description de la PR.
- La branche est supprimée après le merge.
- Le gate commente la PR pour dire pourquoi elle était éligible au merge direct.

Exemples typiques de merge direct : correction de bug couverte par un test de régression,
refactor interne sans changement de comportement, documentation, messages d'erreur,
amélioration de tests, ajout d'une dépendance de développement.

## Délégation

Le merge direct sur `main` est une délégation accordée explicitement par le propriétaire du
projet. Pour la retirer, remplacez cette section par « Le gate ne merge jamais : il recommande
et un humain merge. » — le gate s'y conformera.

## Révision du document

Toute modification de ce fichier passe par une PR et une relecture humaine (voir le tableau
ci-dessus). L'historique git est la trace des changements de politique.
