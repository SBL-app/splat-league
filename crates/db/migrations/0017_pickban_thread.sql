-- Pick/ban dans le fil de match (#90) : message de déroulé, édité à chaque étape (y compris après un délai dépassé,
-- hors de toute interaction), et aide éphémère montrée une seule fois à chaque capitaine. Expand seulement : colonnes nullables.
ALTER TABLE "matches" ADD COLUMN "discord_pickban_message_id" text;
ALTER TABLE "users" ADD COLUMN "pickban_help_shown_at" timestamp with time zone;
