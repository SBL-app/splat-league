# Glossaire

Vocabulaire du projet. Les termes du modèle de base (Division, Semaine, Match, Manche, SeasonTeam) sont définis au §2 de `SPEC.md` ; ils ne sont pas redéfinis ici.

## Termes de base (renvois vers `SPEC.md` §2)

- **Division** : niveau de classement d'une saison, rang 1 = la plus haute. Voir §2 et §5.
- **Semaine** : unité du calendrier d'une division. Voir §6.
- **Match** : rencontre entre deux équipes, jouée en Bo7. Voir §9.
- **Manche** (Game) : une partie d'un match ; `crates/core/src/score.rs`. Voir §9 et §10.
- **SeasonTeam** : inscription d'une équipe à une saison, porte le roster. Voir §2.

## Pré-saison

- **Pré-saison** : phase optionnelle au début d'une saison, sans divisions, jouée en rondes suisses pour situer les équipes avant la saison régulière. `SPEC.md` §16. Dans le code : `MatchKind::Preseason` (`crates/core/src/standings.rs`).
- **Saison régulière** : la saison en divisions (round-robin) ; elle commence à `seasons.first_monday`, après la pré-saison. Les matchs de pré-saison n'y comptent pas.
- **Ronde suisse** : une semaine de la pré-saison. Les équipes de même bilan s'affrontent, sans revanche. `crates/core/src/swiss/pairing.rs` (`pair_swiss_round`).
- **Seeding** : ordre de référence de la ronde 1 (division puis rang de la saison précédente, nouvelles équipes à la fin au hasard). `crates/core/src/swiss/seeding.rs` (`seed_preseason`).
- **Bilan** : nombre de victoires (et de défaites) d'une équipe en pré-saison ; les équipes de même bilan sont appariées entre elles. `SwissStandingRow::wins` / `losses`.
- **Buchholz** : somme des victoires des adversaires appariés, matchs non joués compris ; un bye n'apporte aucun adversaire. Deuxième critère du classement suisse. `SwissStandingRow::buchholz`.
- **Bye** : ronde sans adversaire quand le nombre d'équipes est impair, au plus une fois par équipe ; compté comme une victoire 4-0, mais pas comme un match joué. `SwissResult::Bye`, table `preseason_byes`.
- **Match non joué** : match de pré-saison non joué à la deadline ; ni forfait, ni report, ni sanction, ni victoire, ni défaite. `DeadlineOutcome::NotPlayed` (`crates/core/src/postpone.rs`), `SwissResult::NotPlayed`.
- **Éligibilité** : droit d'une équipe à être placée en saison régulière (inscrite, roster d'au moins 4 joueurs, minimum de matchs joués si la pré-saison est obligatoire). `check_preseason_eligibility` (`crates/core/src/swiss/eligibility.rs`).
- **Forçage d'éligibilité** : décision de l'admin qui contourne le minimum de matchs d'une équipe, mais pas le roster minimum ni l'inscription. `EligibilityInput::forced`.
- **Proposition de placement** : répartition suggérée des équipes en divisions d'après le classement suisse, avec les colonnes « à placer » et « non éligible » ; elle n'a d'effet qu'une fois validée par l'admin. `propose_placement` (`crates/core/src/swiss/placement.rs`).
- **Conteneur de pré-saison** : ligne de `divisions` de type `preseason` (`rank = 0`), non classée et non affichée comme une division, qui porte les semaines et les matchs de la pré-saison.

## Import SplatNet 3

- **Battle** : partie telle que renvoyée par l'API SplatNet 3, avant son association à une manche d'un match. Terme repris de l'API, réservé à l'import ; une fois associée, on parle de **manche**. `ImportedBattle` (`crates/core/src/import.rs`), table `imported_battles`.
