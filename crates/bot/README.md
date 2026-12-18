# Bot Discord

## File d'événements site -> bot

Le site écrit dans `bot_events` (`splat_db::bot_events::enqueue_bot_event`, dans la transaction de l'écriture métier) ;
le bot lit la table toutes les 5 s (`crates/bot/src/events.rs`), traite les événements un par un dans l'ordre de création,
et appelle le gestionnaire enregistré pour leur `kind`. Succès : `processed_at`. Échec : `attempts + 1` et `last_error` ;
à 5 tentatives, `failed_at` (l'événement n'est plus relu, il reste en base pour diagnostic). Un `kind` sans gestionnaire
est abandonné immédiatement (« aucun gestionnaire »). Sur `SIGTERM`, l'événement en cours est terminé puis la boucle sort.

**Un gestionnaire doit être idempotent** : un événement peut être rejoué après un crash entre l'envoi Discord et
`mark_bot_event_done`.

Aucune permission Discord supplémentaire n'est requise par ce mécanisme ; les tickets consommateurs listeront les leurs ici.
