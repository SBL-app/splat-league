# ADR 0002 — Pré-saison en rondes suisses

- **Statut** : remplacée par l'ADR 0004 (`0004-preseason-seeding-elo.md`)
- **Date** : 2026-12-18
- **Concerne** : SPEC §16, ticket parent #6

## Contexte

L'admin place les équipes en divisions à la main, sans référence de niveau fiable, surtout pour les nouvelles équipes. En pratique, les ligues organisent une pré-saison pour situer les équipes avant la saison régulière ; l'outil ne la gère pas.

## Décision

Pré-saison **optionnelle**, au début de la saison, **sans divisions**, en **rondes suisses** (une par semaine, même format de match qu'une rencontre normale, ni report ni rattrapage). Son classement (victoires, Buchholz, différence de manches, confrontation directe) alimente une **proposition de placement** en divisions que l'admin ajuste puis **valide** : aucun placement n'est appliqué sans validation.

La pré-saison s'appuie sur un conteneur technique (une entrée de `divisions` de type `preseason`) plutôt que sur une division facultative, pour réutiliser la planification, le pick/ban et l'import existants.

## Conséquences

- Les équipes s'affrontent selon leur niveau réel après quelques rondes, avec un nombre de rondes (⌈log₂ N⌉ suggéré) indépendant du nombre d'équipes.
- La pré-saison est indicative : un match non joué reste « non joué », une égalité non tranchée donne un rang partagé.
- Il faut des règles dédiées : appariement, bye, classement, éligibilité, proposition de placement (`crates/core/src/swiss/`).
- Le conteneur `rank = 0` exige que les écrans de divisions l'ignorent.
- Le placement reste une décision humaine : l'admin garde la main, au prix d'une étape de validation.

## Alternatives écartées

- **Groupes provisoires en round-robin** : un tour complet par groupe coûte beaucoup de matchs, et des groupes formés sans niveau connu donnent des écarts de force qui rendent les résultats peu comparables entre groupes.
- **Placement entièrement automatique** : hors scope. La pré-saison est indicative (matchs non joués, byes) ; l'admin doit pouvoir corriger et trancher les cas limites.
