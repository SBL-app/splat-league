# ADR 0004 — Pré-saison : seeding du staff, matchs de niveau proche et Elo

- **Statut** : acceptée
- **Date** : 2026-12-22
- **Concerne** : SPEC §16
- **Remplace** : ADR 0002 (rondes suisses)

## Contexte

Les rondes suisses de l'ADR 0002 ignorent ce que le staff sait déjà. La ronde 1 oppose la première équipe à la dernière, un match qui n'apprend rien, et la proposition de placement suit le nombre de victoires, sans tenir compte du niveau des adversaires. Le propriétaire veut l'inverse : une estimation du staff, des matchs entre niveaux proches pour la vérifier, puis une décision du staff avec les résultats sous les yeux. Il veut aussi que les équipes puissent jouer autant de matchs libres qu'elles le souhaitent.

## Décision

- Le staff établit un premier seeding ordonné, coupé en divisions provisoires.
- L'outil propose un match par semaine entre équipes de zones identiques ou voisines ; l'admin ajuste et publie. Les matchs libres sont illimités.
- Le niveau est estimé par un **Elo recalculé sur tous les matchs**, avec le premier seeding comme point de départ. Le calcul se fait manche par manche.
- Le second seeding part du classement actuel, comparé au classement prévu et justifié par les résultats inattendus. L'admin valide.
- Seeding, Elo et classement restent réservés au staff.

### Calcul

Maximum a posteriori d'un modèle de Bradley-Terry sur les manches. Pour chaque équipe, `r` est attiré vers son point de départ (écart-type 130). La probabilité de gagner une manche contre une équipe est `1 / (1 + 10^(-0,45 × écart / 400))`. Points de départ espacés de 22 par place. Ces trois constantes sont un réglage initial, à revoir sur les données réelles.

## Justification

Simulation de 600 pré-saisons par cas (36 équipes, 5 divisions, 4 semaines ; niveaux et bruit inventés). Nombre moyen d'équipes dans la mauvaise division :

| Classement | Matchs proposés seuls | Avec 108 matchs libres |
|---|---|---|
| Premier seeding | 17,6 | 17,6 |
| Elo, victoire seule | 15,5 | 13,2 |
| Elo, manche par manche | 14,9 | 12,3 |

Le gain du score est faible mais net (0,6 à 0,9 équipe, intervalle à 95 % de ± 0,2), y compris quand l'équipe qui mène se relâche. Un simple décalage de places après une victoire surprise n'améliorait pas le seeding.

## Conséquences

- Le classement ne dépend ni de l'ordre des matchs ni du nombre de matchs joués contre une même équipe faible.
- Quatre matchs corrigent peu : le jugement du staff reste indispensable, et les matchs libres sont utiles.
- Le code des rondes suisses (`crates/core/src/swiss/`) et le classement public de pré-saison sont à remplacer. Aucune pré-saison n'a encore été jouée : pas de données à reprendre.

## Alternatives écartées

- **Rondes suisses** (ADR 0002) : voir contexte.
- **Elo classique, match après match** : précision équivalente dans une simulation préliminaire, mais le résultat dépend de l'ordre des matchs et une correction de score oblige à tout rejouer.
- **Placement automatique** : l'admin garde la décision.
