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
