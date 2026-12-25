# Glossaire

Vocabulaire du projet. Les termes du modèle de base (Division, Semaine, Match, Manche, SeasonTeam) sont définis au §2 de `SPEC.md` ; ils ne sont pas redéfinis ici.

## Termes de base (renvois vers `SPEC.md` §2)

- **Division** : niveau de classement d'une saison, rang 1 = la plus haute. Voir §2 et §5.
- **Semaine** : unité du calendrier d'une division. Voir §6.
- **Match** : rencontre entre deux équipes, jouée en Bo7. Voir §9.
- **Manche** (Game) : une partie d'un match ; `crates/core/src/score.rs`. Voir §9 et §10.
- **SeasonTeam** : inscription d'une équipe à une saison, porte le roster. Voir §2.

## Playoffs

Règles : `SPEC.md` §6 et §10.

- **Phase régulière** : les matchs d'une division avant ses playoffs, rattrapage et départage compris.
- **Playoffs** : phase finale facultative d'une division, entre ses N premières équipes.
- **Arbre gagnant** / **arbre perdant** : en élimination double, où joue une équipe sans défaite / après une défaite.
- **Tour** : matchs de playoffs joués la même semaine.
- **Case** : place d'un match dans l'arbre, qui existe avant que ses équipes soient connues. `Slot` (`crates/core/src/playoffs.rs`).
- **Place de qualification** : rang de phase régulière d'une qualifiée, figé au démarrage. `season_teams.playoff_seed`.
- **Grande finale** : finale de l'élimination double, entre les vainqueurs des deux tableaux.

## Tournois

Règles : `SPEC.md` §6.

- **Tournoi** : saison sans phase régulière, jouée en arbre par toutes ses équipes. `seasons.kind = 'tournament'`, `crates/db/src/tournament.rs`.
- **Tête de série** : place d'une équipe dans l'ordre d'un tournoi (1 = la meilleure). Même colonne que la place de qualification : `season_teams.playoff_seed`.
- **Exemption** : passage direct au deuxième tour, accordé aux premières têtes de série quand le tableau n'est pas complet.

## Pré-saison

Règles : `SPEC.md` §16.

- **Pré-saison** : phase qui précède la saison régulière (activée par défaut, obligatoire si elle existe), où les matchs confirment ou contredisent le niveau estimé des équipes.
- **Saison régulière** : la saison en divisions (round-robin) ; elle commence à `seasons.first_monday`. Les matchs de pré-saison n'y comptent pas.
- **Seeding** : liste ordonnée de toutes les équipes, coupée en divisions. Le **premier seeding** précède les matchs, le **second seeding** fixe les divisions de la saison régulière.
- **Répartition en divisions** : le second seeding tel que le staff l'enregistre. Ouverte à la publication de la dernière semaine de pré-saison, ou à la fin de celle-ci, modifiable jusqu'à la génération des calendriers.
- **Équipe tardive** : équipe ajoutée au premier seeding après la publication de la première semaine. Sa place se corrige jusqu'à la publication de son premier match.
- **Division provisoire** : tranche du premier seeding. Repère de niveau, pas une inscription en division.
- **Classement prévu** / **classement actuel** : ordre du premier seeding / ordre par Elo après les matchs. Réservés au staff.
- **Elo** : estimation du niveau d'une équipe, qui part du premier seeding et se recalcule sur tous les matchs de pré-saison.
- **Match proposé** : match choisi par l'outil, ajusté par l'admin, puis publié. Un par équipe et par semaine.
- **Match libre** : match de pré-saison convenu entre deux capitaines. Sans limite.
- **Défi** : proposition de match libre d'une équipe à une autre, en attente jusqu'à ce qu'elle soit acceptée, refusée ou annulée.
- **Intention** : raison d'un match proposé, « confirmer le niveau » ou « tester la limite ». Réservée au staff.
- **Résultat inattendu** : victoire contre une équipe prévue au-dessus, ou défaite contre une équipe prévue en dessous.
- **Repos** : semaine sans match proposé quand le nombre d'équipes est impair. Ne rapporte rien.
- **Match non joué** : match de pré-saison non joué à l'échéance ; sans forfait, report, sanction ni effet sur l'Elo. `DeadlineOutcome::NotPlayed` (`crates/core/src/postpone.rs`).
- **Éligibilité** : droit d'une équipe à être placée en saison régulière (inscrite, roster d'au moins 4 joueurs, minimum de matchs joués).
- **Forçage d'éligibilité** : décision de l'admin qui contourne le minimum de matchs d'une équipe, mais pas le roster minimum ni l'inscription.
- **Inscription exceptionnelle** : inscription d'une équipe après la fermeture automatique, par un lien à usage unique créé par un admin. `registration_links`.
- **Conteneur de pré-saison** : ligne de `divisions` de type `preseason` (`rank = 0`), non affichée comme une division, qui porte les semaines et les matchs de la pré-saison.

## Import SplatNet 3

- **Battle** : partie telle que renvoyée par l'API SplatNet 3, avant son association à une manche d'un match. Terme repris de l'API, réservé à l'import ; une fois associée, on parle de **manche**. `ImportedBattle` (`crates/core/src/import.rs`), table `imported_battles`.
