-- Relance du jeudi et rappel 1 h avant le match (#94). Expand seulement : colonnes nullables, aucune donnée à reprendre.
ALTER TABLE "matches" ADD COLUMN "nudge_sent_at" timestamp with time zone;
ALTER TABLE "matches" ADD COLUMN "reminder_sent_at" timestamp with time zone;
