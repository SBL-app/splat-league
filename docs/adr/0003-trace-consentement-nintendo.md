# ADR 0003 — Trace du consentement à l'import SplatNet 3

- **Statut** : proposée (à valider par le propriétaire)
- **Date** : 2026-12-19
- **Concerne** : SPEC §13, ticket #191 (parent #8)

## Contexte

La liaison du compte Nintendo est volontaire et suppose le consentement explicite du joueur : son jeton sert à interroger SplatNet 3, et des jetons dérivés sont transmis à un tiers (nxapi). Il faut pouvoir dire quand ce consentement a été donné.

## Décision

`nintendo_links.created_at` (migration `0004_splatnet_import.sql`) est la trace du consentement. `link_nintendo` n'a pas encore d'appelant : le parcours de liaison du site (#193) devra recueillir le consentement explicite du joueur avant de l'appeler. La colonne vaut l'heure de la liaison et elle est remise à jour à chaque nouvelle liaison, puisque le joueur consent de nouveau. Le déliage supprime la ligne : le jeton et la trace disparaissent ensemble.

## Conséquences

- Aucune migration : la colonne existe déjà.
- Seul le dernier consentement en vigueur est connu, pas l'historique des liaisons et des déliages.

## Alternative écartée

- **Colonne dédiée `consented_at`** : plus explicite, mais redondante tant que la liaison et le consentement ont lieu au même moment. Si le propriétaire la préfère, elle s'ajoute par une migration expand (colonne nullable, remplie depuis `created_at`).
