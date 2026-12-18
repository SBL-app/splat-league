-- Annonce du début de semaine et fils privés de match (#86). Expand seulement : colonne nullable, aucune donnée à reprendre.
ALTER TABLE "weeks" ADD COLUMN "announced_at" timestamp with time zone;
