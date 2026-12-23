# Charte graphique, Splatoon Baguette League

## Couleurs

| Rôle | Nom | Hex |
|---|---|---|
| Fond de page | Grand fond | #4C1D9C |
| Barres, champs, lignes de liste | Coulisses | #280B5C |
| Plaques d'équipe, bouton secondaire | Bandeau | #6533C2 |
| Action principale, score, logo | Citron vert | #C9F53D |
| Texte, élément mis en avant | Lumière | #F6F1FF |
| Texte secondaire sur fond violet | | #D9C8FF |
| Texte secondaire sur Lumière | | #584085 |
| Bord de champ | | #A183E0 |
| Place libre | | #36127A |
| Filet | | #7D50D6 |

Sur Citron vert et sur Lumière, le texte est en Coulisses. Les paires de texte principales ont un contraste d'au moins 4,5:1.

### Mode clair

Relevé sur la maquette « Accueil, mode clair ». Les plaques restent en Bandeau et l'action principale en Citron vert ; le Citron vert n'est jamais un texte sur fond clair.

| Rôle | Hex |
|---|---|
| Fond de page | #F6F1FF |
| Barres, panneaux, lignes de liste | #E3D6FF |
| Bandes diagonales | #D3C1FB |
| Accent (score, repère actif, logo) | #4C1D9C |
| Texte, élément mis en avant | #280B5C |
| Texte secondaire | #584085 |
| Filet | #B79DF0 |

## Typographies (Google Fonts)

- Titres, scores, boutons, noms d'équipe : Big Shoulders Display, 800 et 900
- Textes, champs, listes : Barlow, 400 à 700

## Formes

- Plaques et boutons inclinés : `clip-path: polygon(14px 0, 100% 0, calc(100% - 14px) 100%, 0 100%)`
- Pas d'arrondis ni d'ombres. Bandes diagonales (105°) dans les en-têtes.
- Champs rectangulaires de 48 px de haut, bord de 1 px.

## Badges

- Un badge informe, il ne se clique pas : ni fond, ni biseau, ni Big Shoulders, pour ne pas ressembler à un bouton.
- Repère carré de 10 px suivi du texte en Barlow 600, 16 à 17 px. Repère Citron vert si le statut est actif (Grand fond en mode clair), contour seul sinon.
- Une suite d'étapes (statut de saison) est une ligne fine avec des repères carrés.

## Ton

Un commentateur : au présent, bref, avec de l'élan. Exemple : « Turbo Corail entre en division 2. »

## Compléments pour le site

- La charte n'a ni rouge, ni orange, ni vert : une alerte est un bandeau Lumière précédé de ⚠, une action destructive un bouton rectangulaire à simple contour.
- Les jetons CSS sont en tête de `crates/web/assets/app.css`.

## Note

Les noms de ligue, d'équipes et de joueurs visibles dans les écrans sont des exemples.
