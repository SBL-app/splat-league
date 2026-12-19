-- Reports dans le fil de match (#89). Expand seulement : colonnes nullables.
-- Message « … demande un report » (boutons Accepter / Refuser), pour retirer ses boutons une fois la demande traitée.
ALTER TABLE "postponements" ADD COLUMN "discord_message_id" text;
-- Message posté dans le fil pour un événement : un rejeu (crash avant `processed_at`) ne le reposte pas.
ALTER TABLE "bot_events" ADD COLUMN "discord_message_id" text;
