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

## Début de semaine et fils de match (#86)

Tâche `week-start` (`crates/bot/src/jobs/week_start.rs`, boucle de 60 s, après `week-deadline`) : pour chaque semaine
en cours dont `weeks.announced_at` est nul, division (pas la pré-saison) d'une saison `running` :

1. chaque match de la semaine sans `discord_thread_id` reçoit un **fil privé** dans `#matchs-de-la-semaine`, nommé
   `<équipe A> vs <équipe B> — S<index>` (100 caractères au plus), où seul le staff peut inviter ; l'identifiant est
   enregistré **avant** tout message (jamais de fil en double). Membres : roster actif des deux équipes, puis référents de
   la division (`division_staff`). Premier message : dates de la semaine, configuration de jeu, lien `SITE_URL/matchs/{id}` ;
2. une annonce dans `#matchs-de-la-semaine` liste les matchs (heure fixée ou « à planifier ») avec le lien vers chaque fil
   (pas d'annonce si la semaine n'a aucun match) ;
3. `announced_at` est écrit ;
4. un match reporté qui avait déjà son fil y reçoit « Match reporté en semaine de rattrapage (du … au …) ».

Cet ordre évite les doublons au rejeu : un crash ne peut redoubler que l'annonce. Tant que la semaine est en cours, un
match ajouté après l'annonce (tour de playoffs créé par `advance_playoffs`) reçoit son fil au tour suivant, avec une annonce
qui ne liste que lui. Une semaine finie sans annonce (déploiement en pleine saison, bot arrêté) n'est jamais rattrapée. Une division sans
`weekly_channel_id` est ignorée (réessayée au tour suivant).

Tâche `thread-members` (une fois par heure, au premier tour de chaque heure) : réinvite dans les fils des semaines en
cours tous les membres attendus, ce qui ajoute les joueurs arrivés en cours de semaine. Personne n'est retiré. L'invitation
est idempotente côté Discord ; lister les membres d'un fil demanderait l'intent privilégié `GUILD_MEMBERS`.

Un utilisateur absent du serveur (invitation refusée) est journalisé et ignoré.

Limite connue : un match reporté dans une semaine de rattrapage déjà annoncée (report validé par le staff pendant le
rattrapage) ne reçoit pas l'avis de report dans son fil.

Permissions Discord ajoutées : **Créer des fils privés** (`CREATE_PRIVATE_THREADS`, `1 << 36`) ; « Envoyer des messages
dans les fils » est déjà accordée (#91). Total : `permissions=343597386768`.

## Relance du jeudi et rappel 1 h avant (#94)

Tâches `thursday-nudge` et `match-reminder` (`crates/bot/src/jobs/reminders.rs`, boucle de 60 s), saisons `running`,
messages dans le fil du match :

- `thursday-nudge` : dès le jeudi 00:00 (fuseau de l'organisation, calculé depuis `weeks.starts_at`) de la semaine
  actuelle du match, tant qu'elle est en cours, un match `unscheduled` sans `nudge_sent_at` reçoit « Aucun créneau fixé :
  proposez-en un… » avec la mention des capitaines actuels des deux équipes ; puis `nudge_sent_at`.
- `match-reminder` : un match `scheduled` dont `scheduled_at − 1 h ≤ maintenant < scheduled_at`, sans `reminder_sent_at`,
  reçoit un rappel qui mentionne le roster actif des deux équipes (tout de suite s'il a été fixé moins d'une heure avant) ;
  puis `reminder_sent_at`.

Un match sans fil attend le tour suivant. L'horodatage est écrit après l'envoi : un crash entre les deux peut redoubler
le message. Le passage en rattrapage (`move_to_catchup`) remet `nudge_sent_at` et `reminder_sent_at` à zéro, une nouvelle
heure (`set_schedule`) remet `reminder_sent_at` à zéro : relance et rappel sont refaits. Aucune permission supplémentaire.

## Pré-saison (#27)

Tâches `preseason-deadline` et `preseason-round` (`crates/bot/src/jobs/preseason.rs`), sans message Discord :

- `preseason-deadline` : un match de pré-saison non terminé dont la semaine est échue passe « non joué » (`not_played`),
  sans report, forfait ni événement, quel que soit le statut de la saison (la pré-saison se joue pendant les inscriptions).
- `preseason-round` : une ronde `index >= 2` commencée, sans match ni bye, est générée (`generate_preseason_round`), même
  si des matchs de la ronde précédente ne sont pas joués. Jamais la ronde 1 (lancée par le staff) ; une ronde dont la
  précédente n'est pas générée attend. Plusieurs rondes manquées : une par tour.
