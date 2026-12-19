-- Score annoncé dans le fil de match (#88) : échéance de validation du dernier score posté ; un rejeu ne le reposte pas.
-- Expand seulement : colonne nullable.
ALTER TABLE "matches" ADD COLUMN "score_announced_for" timestamp with time zone;
