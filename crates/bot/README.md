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
`#résultats`, `#matchs-de-la-semaine` (`#matchs-du-tournoi` pour un tournoi) et `#discussion`,
et enregistre leurs identifiants dans `divisions` au fur et à mesure.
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
| `dispute.opened` `{match_id, dispute_id}` | contestation, litige de l'import SplatNet (joueur non inscrit, imports divergents) | Salon staff, avec le motif |
| `match.staff_decision` `{match_id, reason}` | échéance de semaine | Salon staff, avec la raison |
| `move.approved` `{move_id}` | transfert validé | Fil du match le plus récent de l'équipe quittée, sinon message privé à ses capitaines |
| `season.tie_detected` `{season_id, division_id, team_ids}` | rapport de clôture (`season_closing_report`), une fois par groupe à égalité | Salon staff, lien vers `/admin/saisons/{season_id}/cloture` (aucune permission supplémentaire) |

| `match.import_divergent` `{match_id, manual: {a, b}}` | import SplatNet qui valide un score différent du score saisi à la main | Salon staff (lien vers le match), puis capitaines des deux équipes dans le fil du match, sinon en message privé |
| `team.no_nintendo_link` `{season_team_id}` | `nintendo::enqueue_teams_without_link` (déliage, départ d'un joueur lié), si l'organisation impose l'import | Salon staff, puis capitaines en message privé ; rien si un joueur s'est lié depuis |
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

Les tours d'un tournoi passent par une boucle à part de 5 s (`jobs::tournament_registry`) : matchs suivants créés, puis fils
ouverts aussitôt.

Tâche `week-start` (`crates/bot/src/jobs/week_start.rs`, boucle de 60 s, après `week-deadline`) : pour chaque semaine
en cours dont `weeks.announced_at` est nul, division (pas la pré-saison) d'une saison `running` :

1. chaque match de la semaine sans `discord_thread_id` reçoit un **fil privé** dans `#matchs-de-la-semaine`, nommé
   `<équipe A> vs <équipe B> — S<index>` (100 caractères au plus), où seul le staff peut inviter ; l'identifiant est
   enregistré **avant** tout message (jamais de fil en double). Membres : roster actif des deux équipes, puis référents de
   la division (`division_staff`). Premier message : dates de la semaine, configuration de jeu, lien `SITE_URL/matchs/{id}` ;
2. une annonce dans `#matchs-de-la-semaine` liste les matchs (heure fixée ou « à planifier ») avec le lien vers chaque fil
   (pas d'annonce si la semaine n'a aucun match) ;
3. `announced_at` est écrit.

Une annonce longue est découpée en messages de 1 800 caractères au plus, titre répété. Chaque message est enregistré dès
son envoi dans `week_announcements` (migration `0020`), avec les matchs qu'il porte : après une panne, seuls les matchs
restants sont annoncés.

Un match reporté garde son fil ; l'avis de report y est posté au moment de la décision (#89), pas ici.

Cet ordre évite les doublons au rejeu : un crash ne peut redoubler que l'annonce. Tant que la semaine est en cours, un
match ajouté après l'annonce (tour de playoffs créé par `advance_playoffs`) reçoit son fil au tour suivant, avec une annonce
qui ne liste que lui. Une semaine finie sans annonce (déploiement en pleine saison, bot arrêté) n'est jamais rattrapée. Une division sans
`weekly_channel_id` est ignorée (réessayée au tour suivant).

Tâche `thread-members` (une fois par heure, au premier tour de chaque heure) : réinvite dans les fils des semaines en
cours tous les membres attendus, ce qui ajoute les joueurs arrivés en cours de semaine. Personne n'est retiré. L'invitation
est idempotente côté Discord ; lister les membres d'un fil demanderait l'intent privilégié `GUILD_MEMBERS`.

Un utilisateur absent du serveur (invitation refusée) est journalisé et ignoré.

Permissions Discord ajoutées : **Créer des fils privés** (`CREATE_PRIVATE_THREADS`, `1 << 36`) ; « Envoyer des messages
dans les fils » est déjà accordée (#91). Total : `permissions=343597386768`.

**Durée d'un passage** : les tâches de la boucle de 60 s s'exécutent l'une après l'autre, et le tour suivant attend la fin
du précédent (ticks manqués sautés) : deux passages de `week-start` ne se chevauchent jamais dans un processus. Ouvrir 18
fils demande environ 200 appels Discord ; `week-start` et `thread-members` passent donc en dernier. Un passage long ne
retarde que le tour suivant : rappels et échéances de quelques minutes au plus. Les délais de pick/ban et la file
d'événements ont leur propre boucle.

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

## Pré-saison : brouillon, publication, échéance (#223, #225)

Tâches de `crates/bot/src/jobs/preseason.rs`, sans message Discord direct :

- `preseason-deadline` : un match de pré-saison non terminé dont la semaine est échue (match libre : la pré-saison
  entière) passe « non joué » (`not_played`),
  sans report ni forfait, quel que soit le statut de la saison (la pré-saison se joue pendant les inscriptions). Une fois
  toutes les échéances du tour appliquées, `preseason.matches_not_played` signale au staff les matchs pas encore signalés.
  Les événements déjà enfilés servent de mémoire : jamais deux fois le même match, même après un redémarrage.
- `preseason-draft` : le lundi 00:00, crée le conteneur si besoin et génère le brouillon de la semaine en cours. Le staff
  est prévenu par `preseason.draft_ready` ; rien n'est visible des joueurs avant la publication sur le site.
- `preseason-minimum` : signale les équipes dont les matchs joués et les matchs encore possibles (proposés publiés, libres
  acceptés) ne suffisent plus pour le minimum. `played` compte comme l'éligibilité ; il dépend du seeding, donc il ne va
  qu'au staff. Une semaine pas encore publiée compte comme un match possible. `season_teams.preseason_min_warned_at` est écrit
  avec l'événement : jamais deux fois, même après un redémarrage. Équipes à l'éligibilité forcée exclues.

**Publication** : `week-start` traite aussi les semaines de pré-saison publiées et pas finies (saison en inscription ou en
cours), dans la minute, même publiées avant leur lundi. Il crée d'abord les salons qui manquent
(`divisions::ensure_channels`, un appel à la fois avec `challenge.accepted`), puis suit l'ordre d'une semaine normale : fils
privés `<A> vs <B> — pré-saison S<index>`, annonce (équipe au repos comprise), `announced_at`. Ni intention, ni
avertissement, ni seeding dans les messages. Les matchs libres n'y figurent pas : `challenge.accepted` s'en charge.

| Événement | Émis par | Effet |
|---|---|---|
| `match.replaced` `{week_id, thread_id, announcement_ids, team_a_id, team_b_id}` | `swap_teams` sur une semaine publiée, pour chaque match remplacé qui avait un fil ou une annonce | Avis dans l'ancien fil, retrait des joueurs des deux équipes, partis compris (sauf les référents), puis correction des messages d'annonce concernés. Le fil reste, pour le staff |
| `preseason.minimum_unreachable` `{season_id, season_team_id, played, min, over}` | tâche `preseason-minimum`, une fois par équipe | Salon staff (lien vers le seeding), puis capitaines en message privé, sans rien du seeding ni de l'Elo. `over` : pré-saison finie, plus de match libre possible |
| `preseason.matches_not_played` `{season_id, match_ids}` | tâche `preseason-deadline`, une fois par échéance où il manque des matchs (les matchs libres avec la dernière semaine) | Salon staff : un seul message avec la liste, lien vers la pré-saison |
| `preseason.deadline_changed` `{match_id}` | `set_preseason_config` (durée modifiée), pour chaque match libre à jouer qui a un fil | Nouvelle échéance dans le fil du match |

Échange après publication : les matchs touchés sont supprimés et recréés, donc les boutons de l'ancien fil répondent « match
introuvable ». Au tour suivant, `week-start` ouvre les fils des nouveaux matchs et poste « changement d'adversaires » avec
ces matchs seulement. Dans l'annonce d'origine, les matchs remplacés disparaissent, l'équipe au repos est mise à jour et
une ligne renvoie à la nouvelle annonce.

**Écart connu** : le bot retire les joueurs passés par les deux équipes, pas les membres réels du fil. Les lister exige
l'intent privilégié `GUILD_MEMBERS`. Une personne invitée à la main, hors de ces équipes, reste dans l'ancien fil.

Aucune permission supplémentaire : le bot a créé ces fils privés, il peut en retirer des membres.

## Matchs libres de pré-saison (#226)

Événements enfilés par `crates/db/src/preseason_challenges.rs`, dans la transaction ; code : `crates/bot/src/challenges.rs`.

| Événement | Émis par | Effet |
|---|---|---|
| `challenge.created` `{challenge_id}` | `create_challenge` | Message privé aux capitaines de l'équipe défiée, avec le lien vers la page de l'équipe ; rien si le défi n'est plus en attente. Rien non plus si un message est réellement parti (noté dans `bot_events.discord_message_id`) pour un défi annulé de la même équipe vers la même adversaire, créé dans les 24 h précédentes |
| `challenge.accepted` `{match_id}` | `accept_challenge` | Fil privé `<A> vs <B> — match libre` (mêmes membres et boutons qu'un match normal, sans report), puis annonce dans `#matchs-de-la-semaine` de la pré-saison |

Le conteneur de pré-saison est créé sans `division.created` : ses salons sont créés au premier match libre accepté
ou à la première semaine publiée (`divisions::ensure_channels`). Rejeu de `challenge.accepted` : le fil (`matches.discord_thread_id`), son premier message
(`matches.discord_first_message_id`) et l'annonce (`bot_events.discord_message_id`) déjà enregistrés ne sont pas refaits.
Chacun est enregistré juste après l'appel Discord : un crash entre les deux peut le doubler, fil compris (au moins une
fois, comme les autres gestionnaires). De même, un crash avant `processed_at` peut doubler les messages privés de
`challenge.created`.

Salons impossibles à créer (serveur introuvable, permission manquante) : `challenge.accepted` échoue avec un `last_error`
explicite, puis est abandonné à la 5e tentative (`failed_at`). Le match reste planifiable et jouable sur le site, sans fil. Un message privé refusé est journalisé sans échec : le défi reste affiché dans « Mon espace » du site.

Un match libre se joue jusqu'à la fin de la pré-saison : `thread-members` suit son fil jusque-là, et `thursday-nudge` le
relance le jeudi de la dernière semaine. Relance, rappel et membres valent aussi pour une saison en inscription, pendant
laquelle se joue la pré-saison. Aucune permission supplémentaire.

## Planification dans le fil de match (#87)

Le premier message du fil porte le bouton **Proposer un créneau** tant que le match est `unscheduled`. Il ouvre une
modale (date `JJ/MM`, heure `21h`, `21h30` ou `21:00`, lues dans le fuseau de l'organisation, année déduite de la semaine
du match : `slots::parse_slot`) → `propose_slot`. Le bot poste alors dans le fil « **Équipe** propose le … à … » avec
**Accepter** (`accept_slot`) et **Retirer** (`withdraw_slot`, auteur seulement). À l'acceptation, l'auteur du clic
reçoit une confirmation éphémère, puis le gestionnaire de `slot.accepted` poste « Match fixé au … », l'épingle
(l'ancienne annonce est désépinglée), retire les boutons des créneaux (« Retiré. ») et celui du premier message. Un
créneau proposé sur le site avant la création du fil y est posté par `week-start`, juste après le premier message. Refus du service
(`NotCaptain`, même équipe, hors semaine…) : réponse éphémère. Code : `crates/bot/src/slots.rs`.

Événements enfilés par `crates/db/src/slots.rs`, dans la transaction :

| Événement | Émis par | Effet |
|---|---|---|
| `slot.proposed` `{match_id, slot_id, origin}` | `propose_slot` | Message du créneau dans le fil, si `origin = "site"` |
| `slot.accepted` `{match_id, slot_id, origin}` | `accept_slot` | « Match fixé au … » épinglé, etc., **quelle que soit l'origine** |
| `match.scheduled_by_staff` `{match_id}` | `staff_set_schedule` (site) | Idem |

Une proposition faite dans le fil y est postée immédiatement ; son événement porte `origin: "bot"` et le gestionnaire ne
fait rien (jamais deux messages). Rejeu de `slot.proposed` : rien si le créneau a déjà son message
(`slot_proposals.discord_message_id`). L'heure fixée est toujours annoncée par la file, pour survivre à une panne Discord
au moment du clic ; rejeu : rien si `matches.schedule_announced_for` vaut déjà `scheduled_at` (une nouvelle heure est
réannoncée). Identifiants en base (migration `0013`) : `matches.discord_first_message_id`,
`matches.discord_schedule_message_id`, `slot_proposals.discord_message_id`. Épinglage et modifications sont au mieux
(échec journalisé, sans rejeu).

Limites connues : un créneau retiré sur le site garde ses boutons dans le fil (le clic répond « Créneau plus ouvert ») ;
un fil créé avant cette version n'a pas de premier message connu, donc pas de bouton ; un crash entre l'envoi d'une
annonce et son enregistrement peut la doubler (au moins une fois, comme les autres gestionnaires).

Permission Discord ajoutée : **Épingler des messages** (`PIN_MESSAGES`, `1 << 51` ; avant 2026, « Gérer les messages »
suffisait). Modifier ses propres messages et répondre aux interactions n'en demandent aucune.
Total : `permissions=2252143411072016`.

## Score dans le fil de match, cartes imposées (#88)

Le premier message du fil porte **Saisir le score** pour un match `scheduled` ou `in_progress` d'une semaine en cartes
imposées. Un capitaine reçoit un message éphémère qui déroule les manches (« Manche 2 — Mode, Carte : qui a gagné ? »
[Équipe A] [Équipe B] [Annuler]), chaque clic remplaçant le message (`Reply::Update`) ; les manches saisies voyagent dans
le `custom_id` (`v1:score:game:<match>:ABA`, aucune mémoire du processus). À 4 manches gagnées : récapitulatif et
**Soumettre** → `submit_score`. Refus du service (`NotCaptain`, score invalide…) : réponse éphémère. Code :
`crates/bot/src/scores.rs`.

| Événement | Émis par | Effet |
|---|---|---|
| `match.score_submitted` `{match_id}` | `mark_awaiting_validation` (saisie du bot ou du site, fin du pick/ban) | « Score proposé » dans le fil : score, manches, équipe qui a saisi, échéance de validation automatique, boutons **Valider** et **Contester** ; le premier message perd « Saisir le score » |

Le message est toujours posté par le gestionnaire, quelle que soit l'origine (une panne Discord au clic ne le perd pas) ;
rejeu : rien si `matches.score_announced_for` (migration `0014`, avec `discord_score_message_id`) vaut déjà l'échéance de
validation. Le premier message est rafraîchi à chaque fois, même sans nouveau message. **Valider**
(`confirm_score`) remplace le message par le score suivi de « Score validé. », sans boutons ; **Contester** ouvre une modale
(motif, capitaine adverse seulement) → `contest_score`, puis « Score contesté, le staff a été prévenu. » (la notification staff vient de
`dispute.opened`, #91). L'équipe qui a saisi reçoit « Pas capitaine de l'équipe adverse. ».

`match.result_final` (validation automatique ou sur le site, décision du staff, forfait) nettoie aussi le fil : le premier
message perd ses boutons et le message du score devient « score + Score validé. » (forfait : boutons retirés seulement), au
mieux, avant l'annonce de `#résultats`. `scores::register` remplace pour cela le gestionnaire de `announcements::register`
(appelé avant lui dans `event_registry`), qu'il appelle ensuite.

Limites connues : les boutons d'équipe s'appellent « Équipe A » et « Équipe B » (les noms sont dans le texte : `Button.label`
est un `&'static str`) ; un score contesté sur le site garde ses boutons dans le fil jusqu'à la décision du staff (le clic répond
« Transition de statut interdite : le match n'attend pas de validation ») ; un crash entre l'envoi et l'enregistrement peut doubler le message. Aucune permission
supplémentaire.

## Pick/ban dans le fil de match (#90)

Le premier message du fil porte **Lancer le match** pour un match `scheduled` d'une semaine en pick/ban (capitaine
des deux équipes) → `start_pickban_match`. Le bot poste alors un **message de déroulé** unique
(`matches.discord_pickban_message_id`, migration `0017`), réécrit après chaque étape : manches jouées, cartes bannies,
phase, équipe attendue, fin du délai (`<t:…:R>`). Phase `awaiting_result` : boutons **Équipe A** / **Équipe B**
(n'importe quel capitaine, `v1:pickban:win:<match>:<manche><A|B>`) ; phase `ban` / `pick` : menu des cartes disponibles
(`available_stages`, `v1:pickban:stage:<match>:<manche>`), que seul le capitaine du côté attendu peut utiliser. Chaque
action → `record_pickban_step`, qui revalide tout sous verrou ; refus (mauvais côté, carte indisponible, hors phase) :
réponse éphémère. Le numéro de manche du `custom_id` écarte un clic venu d'un message en retard (« Cette étape est
passée »). En fin de pick/ban, `mark_awaiting_validation` enfile `match.score_submitted` : la validation passe par les
boutons de #88. La première interaction d'un capitaine avec un pick/ban lui montre l'aide (SPEC §9 en 5 lignes, une
fois par utilisateur : `users.pickban_help_shown_at`). Code : `crates/bot/src/pickban.rs`.

**Délais** : tâche `pickban-timeouts`, sur sa propre boucle de 5 s (`jobs::fast_registry`, `jobs::FAST_PERIOD`) : pour
chaque match en pick/ban `in_progress`, `apply_pickban_timeout` avec la phase courante (sans effet avant l'échéance,
calculée depuis la dernière étape en base, ni si quelqu'un a joué entre-temps), puis le message de déroulé est réécrit.
Aucune minuterie en mémoire : la reprise après redémarrage est le premier tour de la boucle. Un match en échec est
journalisé en `warn` une fois, puis en `debug` tant qu'il échoue.

**Message de déroulé** (`matches.discord_pickban_message_id`) : `null` sans lancement par le bot, `''` après le
lancement tant qu'aucun message n'est retenu, sinon son identifiant. Le message est posté par le clic « Lancer le match »
(un échec est journalisé) ; le tour de la boucle poste ceux qui restent à poster, mais **jamais** pour un match passé
`in_progress` sans lancement par le bot (import SplatNet) : pas de déroulé orphelin. Deux posts concurrents (clic et
boucle) : la réservation `… where discord_pickban_message_id = ''` n'en retient qu'un, l'autre est réécrit « Déroulé en
double » sans composants. Seul un message disparu (« Unknown Message », code 10008 : `messages::UnknownMessage`)
redevient à poster ; une panne passagère garde l'identifiant.

Menus déroulants : `Message.select` (25 options au plus, valeurs uniques), la valeur choisie arrive dans
`Input.fields[interactions::SELECTED]`. `validate_week_config` refuse une carte en double dans une liste ; cartes
connues et uniques, une liste en a donc 25 au plus (Splatoon 3 en a 25).

Limite connue : deux rafraîchissements concurrents du message peuvent s'appliquer dans le désordre (le suivant
corrige).
Aucune permission supplémentaire.

## Socle du fil de match : boutons, modales, événements (#87, pour #88 et #89)

**Ajouter un bouton au premier message** : une branche dans `match_thread::first_message_buttons(match_id, status, imposed, postponable)`,
seule source de la rangée de boutons (5 au plus). Après tout changement d'état du match, appeler
`match_thread::refresh_first_message(db, gw, match_id)` : il réécrit les boutons d'après l'état courant sans toucher au
texte (`edit_message` avec un contenu vide).

**Ajouter un `custom_id`** (`crates/bot/src/interactions.rs`) : une variante de `Action`, sa clé dans `key_and_id` et
`parse` (format `v1:<domaine>:<action>:<uuid>[:<suite>]`, 100 caractères au plus ; changer de format = passer à `v2`),
sa branche dans `handle`. La suite facultative porte un petit état (ex. `v1:score:game:<match>:ABAB` pour les manches
déjà saisies) : la variante la garde (`Score(Uuid, String)`), `parse` la reçoit (`rest`), `key_and_id` la rend. Une action qui ouvre une modale se déclare dans `opens_modal` (la modale doit être la
première réponse ; les autres reçoivent d'abord un accusé de réception, Discord laissant 3 s). Un `custom_id` inconnu
répond « Ce bouton n'est plus valable. ».

**Écrire le gestionnaire** : `async fn(db, gw, user, …) -> anyhow::Result<Reply>` dans le module du domaine
(`slots.rs` pour modèle), testable avec un faux `ThreadMessenger` (`crates/bot/tests/slots.rs`). `Reply::Modal`,
`Reply::Ephemeral(texte)` (refus : `interactions::sentence(&erreur)`), `Reply::EphemeralMessage(message)` (éphémère
avec boutons, ex. une saisie en plusieurs clics), `Reply::Update(message)` (remplace le message cliqué, éphémère
compris), `Reply::Done` (effet visible dans le fil).
Une panne (`Err`) répond « Une erreur est survenue. » et est journalisée.

**Messages du fil** : trait `messages::ThreadMessenger` (`post_message` renvoie l'identifiant, `edit_message`,
`pin_message`) ; `Message.buttons` porte une rangée de boutons. Mentions : snowflakes seulement, noms via `neutralize`.

**Événement venu du site** : enfiler dans la transaction du service avec `origin: Origin::as_str()` (`bot_events::Origin`),
ajouter le `kind` à `bot_events::KINDS`, et le gestionnaire au registre (`register` du module, appelé par
`event_registry` dans `lib.rs`). Soit le bot écrit tout de suite et le gestionnaire ne fait rien si `origin = "bot"`
(proposition), soit le gestionnaire écrit toujours, avec une garde d'idempotence en base (heure fixée) : préférable
quand l'oubli du message coûte cher.

## Reports dans le fil de match (#89)

Le premier message du fil porte **Demander un report** tant que le match est `unscheduled` ou `scheduled` →
`request_postponement` ; réponse éphémère avec les reports restants de l'équipe (refus du service, quota compris :
éphémère ; playoffs, tournois et pré-saison : « Aucun report possible en playoffs, en tournoi ni en pré-saison. »). « Accepter » sur un match
qui n'est plus à jouer est refusé (`MatchNotPostponable`) ; « Refuser » reste possible et libère le quota. Le gestionnaire de `postponement.requested` poste « **Équipe** demande un report du match. », mentionne les
capitaines adverses (snowflakes, `allowed_mentions` restreint) et porte **Accepter** / **Refuser**
(`respond_to_postponement`). Code : `crates/bot/src/postponements.rs`.

Événements enfilés par `crates/db/src/postponements.rs`, dans la transaction :

| Événement | Émis par | Message dans le fil |
|---|---|---|
| `postponement.requested` `{match_id, postponement_id}` | `request_postponement` | La demande, avec ses boutons |
| `postponement.answered` `{match_id, postponement_id, accepted}` | `respond_to_postponement` | « Report accepté par l'équipe adverse, en attente du staff. » / « Report refusé par l'équipe adverse. » |
| `postponement.decided` `{match_id, postponement_id, approved, superseded?}` | `decide_postponement` ; `staff_postpone` (`postponement_id` nul) | « Report validé : match en semaine de rattrapage du … au … » / « Report refusé par le staff. » / « Report sans objet (match déjà déplacé ou terminé). » (`superseded`) / « Report décidé par le staff : … » |
| `match.deadline_applied` `{match_id, outcome, loser?, reason?}` | `apply_deadline` (pas la pré-saison) | « Échéance : report automatique… » / « forfait de **Équipe** » / « décision du staff (raison) » |

Tous ces messages viennent des gestionnaires, que l'action soit faite sur le site ou dans le fil : jamais de doublon,
et une panne Discord au moment du clic ne perd rien (la file rejoue). Chaque gestionnaire (sauf la demande) retire
ensuite les boutons des demandes traitées (« Accepté, en attente du staff. », « Validé. », « Refusé. ») et remet à jour
le premier message. Rejeu : rien si la demande a déjà son message (`postponements.discord_message_id`), ni si
l'événement a déjà le sien (`bot_events.discord_message_id`, migration `0015`) ; un crash entre l'envoi et
l'enregistrement peut doubler un message (au moins une fois). `postponement.pending_staff` et `match.staff_decision`
restent au salon staff (#91).

Le bouton est masqué en semaine de rattrapage et pour les playoffs et la pré-saison (`MatchThread::postponable`).

Limite connue : un report validé avant cette version et un match sans fil au moment de la décision n'ont pas d'avis
dans le fil. Aucune permission supplémentaire.
