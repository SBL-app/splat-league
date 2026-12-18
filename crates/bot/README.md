# Bot Discord

Commandes slash : `/statut`, `/inscription`, `/pseudo`, `/equipe`, `/classement` (SPEC §11). Enregistrement par `register-commands`, jamais au démarrage.

Variables : `DISCORD_TOKEN`, `DISCORD_CLIENT_ID`, `DATABASE_URL`, `SITE_URL` (liens des réponses, facultative), `APP_VERSION`.

## Permissions Discord

Intent `GUILDS` seulement. Portée d'invitation `applications.commands` ; les réponses aux commandes slash n'exigent aucune permission de salon supplémentaire (relecture humaine : `docs/merge-policy.md`).
## File d'événements site -> bot

Le site écrit dans `bot_events` (`splat_db::bot_events::enqueue_bot_event`, dans la transaction de l'écriture métier) ;
le bot lit la table toutes les 5 s (`crates/bot/src/events.rs`), traite les événements un par un dans l'ordre de création,
et appelle le gestionnaire enregistré pour leur `kind`. Succès : `processed_at`. Échec : `attempts + 1` et `last_error` ;
à 5 tentatives, `failed_at` (l'événement n'est plus relu, il reste en base pour diagnostic). Un `kind` sans gestionnaire
est abandonné immédiatement (« aucun gestionnaire »). Sur `SIGTERM`, l'événement en cours est terminé puis la boucle sort.

**Un gestionnaire doit être idempotent** : un événement peut être rejoué après un crash entre l'envoi Discord et
`mark_bot_event_done`.

Aucune permission Discord supplémentaire n'est requise par ce mécanisme ; les tickets consommateurs listeront les leurs ici.

## Salons de division (#84)

`create_division` enfile `division.created` et `update_division` (nom modifié) `division.renamed`, `{ "division_id" }`,
dans la même transaction. `division.created` crée la catégorie `<saison> — <division>` (100 caractères au plus) puis
`#résultats`, `#matchs-de-la-semaine` et `#discussion`, et enregistre leurs identifiants dans `divisions` au fur et à mesure.
Un rejeu ne recrée que ce qui manque ou a été supprimé à la main. `division.renamed` renomme la catégorie.
**La suppression d'une division ne touche à rien côté Discord** (on ne détruit pas l'historique des discussions).
Les salons héritent des permissions du serveur (visibles par tous). Code : `crates/bot/src/divisions.rs`
(trait `GuildChannels`, câblage serenity dans `SerenityChannels`).

Permission requise : **Gérer les salons** (`MANAGE_CHANNELS`, valeur `16`), à ajouter au lien d'invitation du bot de test
(`permissions=16`).

## Annonces et notifications staff (#91)

Les services `splat_db` enfilent ces événements dans leur transaction (`crates/bot/src/announcements.rs`). Chaque
gestionnaire relit l'état en base : le payload ne porte que des identifiants.

| Événement | Émis par | Effet |
|---|---|---|
| `match.result_final` `{match_id, corrected}` | confirmation, validation automatique (`auto_validate_scores`), décision ou correction staff, litige rejeté, forfait d'échéance | Message dans `#résultats` de la division (« Résultat corrigé : » si `corrected`) |
| `move.pending_staff` `{move_id}` | réponse positive du joueur, départ demandé | Salon staff |
| `postponement.pending_staff` `{postponement_id}` | accord de l'équipe adverse | Salon staff |
| `dispute.opened` `{match_id, dispute_id}` | contestation | Salon staff, avec le motif |
| `match.staff_decision` `{match_id, reason}` | échéance de semaine | Salon staff, avec la raison |
| `move.approved` `{move_id}` | transfert validé | Fil du match le plus récent de l'équipe quittée, sinon message privé à ses capitaines |
| `season.tie_detected` `{season_id, division_id, team_ids}` | rapport de clôture (`season_closing_report`), une fois par groupe à égalité | Salon staff, lien vers `/admin/saisons/{season_id}/cloture` (aucune permission supplémentaire) |

Salon staff : `notify_staff(env, organization_id, division_id, texte)` mentionne les référents de la division
(`division_staff`), à défaut le rôle `organizations.staff_role_id`, et ajoute le lien `/admin/a-traiter?division=…` (`notify_staff_at` : autre lien).
Sans `staff_channel_id` (ou sans `#résultats` pour une annonce), l'événement échoue avec un message explicite
(`last_error`) et est rejoué selon le délai habituel. Un message privé refusé (MP fermés) est journalisé sans échec.

Mentions : `allowed_mentions` ne contient que les référents ou le rôle visés, jamais `@everyone`/`@here` ; les noms
d'équipe, de joueur et les motifs passent par `messages::neutralize`.

Un rejeu après crash entre l'envoi et `processed_at` peut dupliquer un message (livraison au moins une fois).

Permissions Discord ajoutées : **Voir les salons**, **Envoyer des messages**, **Envoyer des messages dans les fils** ; total avec `MANAGE_CHANNELS` : `permissions=274877910032`.

## Classement du lundi (#99)

Tâche `weekly-standings` (`crates/bot/src/jobs/weekly_standings.rs`, boucle de 60 s) : pour chaque semaine `index >= 2`
commencée dont `weeks.standings_posted_at` est nul, saison `running`, poste le classement de la division dans `#résultats`
(`SITE_URL` pour le lien). Une division sans `results_channel_id` est ignorée (réessayée ensuite) ; plusieurs semaines
manquées : seule la plus récente est postée, les anciennes sont marquées sans envoi. `standings_posted_at` est écrit
après l'envoi réussi. Aucune permission supplémentaire (« Envoyer des messages » dans `#résultats`).

## Pré-saison (#27)

Tâches `preseason-deadline` et `preseason-round` (`crates/bot/src/jobs/preseason.rs`), sans message Discord :

- `preseason-deadline` : un match de pré-saison non terminé dont la semaine est échue passe « non joué » (`not_played`),
  sans report, forfait ni événement, quel que soit le statut de la saison (la pré-saison se joue pendant les inscriptions).
- `preseason-round` : une ronde `index >= 2` commencée, sans match ni bye, est générée (`generate_preseason_round`), même
  si des matchs de la ronde précédente ne sont pas joués. Jamais la ronde 1 (lancée par le staff) ; une ronde dont la
  précédente n'est pas générée attend. Plusieurs rondes manquées : une par tour.
