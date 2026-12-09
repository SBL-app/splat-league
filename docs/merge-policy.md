# Politique de merge — portes à sens unique et portes à double sens

Ce document est la règle que suit le **Gate de merge** (agent Paperclip) pour décider si une
pull request part directement sur `main` ou si elle attend la validation du propriétaire.

Il est versionné ici exprès : pour changer le comportement du gate, modifiez ce fichier.
Le gate lit la version présente sur `main` au moment de sa décision.

## Le principe : quel est le coût d'un retour arrière ?

Chaque PR est classée en l'une de deux catégories :

- **Porte à double sens** (`two-way-door`) : si le changement s'avère mauvais, on le défait
  avec un `git revert` et un redéploiement, sans perte de données ni effet visible durable
  hors du dépôt. Ces PR sont **mergées automatiquement** par le gate.
- **Porte à sens unique** (`one-way-door`) : défaire le changement coûte cher, est risqué
  ou est impossible. Données transformées, secret exposé, contrat public cassé, règle
  sportive appliquée à des matchs réels, infrastructure de prod modifiée. Ces PR attendent
  la **validation explicite du propriétaire**.

La question à se poser : *« si on revert demain matin, est-ce que tout redevient exactement
comme avant ? »* Si la réponse n'est pas un « oui » franc, c'est une porte à sens unique.

## Préalables : aucun merge sans ça

Une PR n'est éligible au merge, automatique ou non, que si **tout** ce qui suit est vrai :

1. Le check `ci` est **vert** (typecheck, tests, migrations drizzle à jour).
2. La boucle **Implémenteur ↔ Relecteur** est terminée : le Relecteur a publié sur la PR une
   revue finale qui **approuve** les modifications, sans remarque bloquante non résolue.
3. La branche est à jour avec `main` et le merge est sans conflit.
4. La PR référence l'issue qu'elle ferme (`Closes #N`).

Si l'un de ces points manque, le gate ne décide pas. Il le dit sur la PR et renvoie la tâche
à l'Implémenteur.

## Porte à sens unique : validation du propriétaire obligatoire

Une PR est une porte à sens unique dès qu'elle touche l'un de ces domaines :

| Domaine | Ce que ça couvre concrètement | Pourquoi on ne revient pas en arrière |
|---|---|---|
| **Migrations de base** | `packages/db/migrations/**`, `packages/db/src/schema.ts` | une migration appliquée en prod transforme des données |
| **Secrets et config de prod** | `.env*`, variables d'environnement, `packages/db/src/crypto.ts` | un secret fuité ou une clé changée ne se « revert » pas |
| **Infrastructure et déploiement** | `docker-compose*.yml`, `Dockerfile*`, `.github/workflows/**`, Caddy, scripts de déploiement et de sauvegarde | casse la prod ou les sauvegardes |
| **Authentification Discord** | OAuth, sessions, permissions de rôles, token du bot | droits accordés ou fuite d'accès |
| **Données Nintendo** | `session_token`, chiffrement, import SplatNet 3 (`packages/core/src/import/**`, `apps/worker/src/splatnet.ts`) | données personnelles de tiers |
| **Règles de classement et de points** | `packages/core/src/standings.ts`, `playoffs.ts`, `roster.ts`, `postpone.ts`, `schedule/**` | des résultats publiés sur des matchs réels |
| **Contrats publics** | commandes slash du bot, routes et URL publiques du site, format des données exposées | des utilisateurs et des liens en dépendent |
| **Cette politique** | `docs/merge-policy.md` | elle définit la délégation elle-même |

S'y ajoutent, indépendamment des fichiers touchés :

- une PR qui **supprime ou désactive des tests** ;
- une PR qui **ajoute une dépendance** de production ;
- une PR de plus de **400 lignes modifiées** hors lockfile, migrations et snapshots ;
- une PR qui n'est rattachée à **aucune issue** ;
- un désaccord Implémenteur ↔ Relecteur qui n'a pas convergé (voir plus bas) ;
- un **doute** du gate : en cas d'hésitation, c'est une porte à sens unique.

Le gate pose le label `one-way-door` sur la PR et n'attend pas passivement. Il poste dans
Paperclip une **carte de décision** adressée au propriétaire, avec :

- le lien de la PR et l'issue fermée ;
- **pourquoi** c'est une porte à sens unique (le domaine ou la condition ci-dessus) ;
- le résumé de la boucle de revue (ce que le Relecteur a demandé, ce qui a été corrigé) ;
- ce qui serait irréversible concrètement, et comment on reviendrait en arrière si besoin ;
- **sa recommandation** (merger, merger après une action précise, ou refuser).

Le propriétaire accepte : le gate merge. Il refuse : le gate renvoie la tâche à
l'Implémenteur avec le motif.

## Porte à double sens : merge automatique

Sinon, préalables verts et aucune des conditions ci-dessus, le gate pose le label
`two-way-door` et fusionne lui-même sur `main`.

- Méthode : **squash merge**, titre = titre de la PR, corps = description de la PR.
- La branche est supprimée après le merge.
- Le gate commente la PR pour dire pourquoi c'était une porte à double sens.

Exemples typiques : correction de bug couverte par un test de régression, refactor interne
sans changement de comportement, nouvel écran ou nouvelle fonction derrière un comportement
qui n'existait pas encore, documentation, messages d'erreur, amélioration de tests, ajout
d'une dépendance de développement.

## La boucle Implémenteur ↔ Relecteur

Le gate ne voit une PR qu'après accord entre l'Implémenteur et le Relecteur :

1. L'Implémenteur ouvre la PR avec la CI verte et demande la revue.
2. Le Relecteur publie sa revue sur la PR en séparant **bloquant** et **suggestion**, et
   propose une classification (`one-way-door` ou `two-way-door`) avec sa raison.
3. S'il y a du bloquant, la tâche repart chez l'Implémenteur. Celui-ci corrige, ou répond
   sur la PR avec un argument s'il conteste une remarque, puis redemande la revue.
4. La boucle s'arrête quand le Relecteur approuve. La tâche passe alors au gate.

Après **trois allers-retours** sans accord, le Relecteur n'insiste pas : il approuve pour
transmission en signalant le désaccord, et le gate traite la PR comme une porte à sens unique
pour que le propriétaire tranche.

La classification finale appartient au gate, d'après ce document. Celle du Relecteur est un
avis. En cas de divergence, c'est la plus prudente qui l'emporte.

## Suivi : le récap du matin

Chaque matin, le propriétaire reçoit un récapitulatif des PR mergées la veille (portes à
double sens mergées automatiquement et portes à sens unique qu'il a validées) et des portes à
sens unique qui attendent encore sa décision. C'est son point de contrôle sur ce qui entre
dans `main` sans lui : s'il voit une PR qui n'aurait pas dû passer en double sens, il la fait
revert et précise ce document.

## Délégation

Le merge automatique des portes à double sens est une délégation accordée explicitement par
le propriétaire du projet. Pour la retirer, remplacez cette section par « Le gate ne merge
jamais : il recommande et un humain merge. » — le gate s'y conformera.

## Révision du document

Toute modification de ce fichier est une porte à sens unique : elle passe par une PR validée
par le propriétaire. L'historique git est la trace des changements de politique.
