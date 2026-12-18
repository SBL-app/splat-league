-- Messages du bot dans le fil de match (#87), pour les modifier ensuite (boutons). Expand seulement : colonnes nullables.
ALTER TABLE "matches" ADD COLUMN "discord_first_message_id" text;
ALTER TABLE "slot_proposals" ADD COLUMN "discord_message_id" text;
