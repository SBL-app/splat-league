-- Score annoncé dans le fil de match (#88) : échéance de validation du dernier score posté ; un rejeu ne le reposte pas.
-- Son message est gardé pour lui retirer ses boutons quand le résultat devient définitif. Expand seulement : colonnes nullables.
ALTER TABLE "matches" ADD COLUMN "score_announced_for" timestamp with time zone;
ALTER TABLE "matches" ADD COLUMN "discord_score_message_id" text;
