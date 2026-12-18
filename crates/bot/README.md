# Bot Discord

Commandes slash : `/statut`, `/inscription`, `/pseudo`, `/equipe`, `/classement` (SPEC §11). Enregistrement par `register-commands`, jamais au démarrage.

Variables : `DISCORD_TOKEN`, `DISCORD_CLIENT_ID`, `DATABASE_URL`, `SITE_URL` (liens des réponses, facultative), `APP_VERSION`.

## Permissions Discord

Intent `GUILDS` seulement. Portée d'invitation `applications.commands` ; les réponses aux commandes slash n'exigent aucune permission de salon supplémentaire (relecture humaine : `docs/merge-policy.md`).
