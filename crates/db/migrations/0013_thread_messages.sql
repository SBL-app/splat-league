-- Messages du bot dans le fil de match (#87), pour les modifier ensuite (boutons). Expand seulement : colonnes nullables.
ALTER TABLE "matches" ADD COLUMN "discord_first_message_id" text;
ALTER TABLE "slot_proposals" ADD COLUMN "discord_message_id" text;
-- Dernier « Match fixé » posté dans le fil et l'heure qu'il annonce : un rejeu ne reposte pas, un changement d'heure si.
ALTER TABLE "matches" ADD COLUMN "discord_schedule_message_id" text;
ALTER TABLE "matches" ADD COLUMN "schedule_announced_for" timestamp with time zone;
