-- Pick/ban dans le fil de match (#90) : message de déroulé, édité à chaque étape (y compris après un délai dépassé,
-- hors de toute interaction), et aide éphémère montrée une seule fois à chaque capitaine. Expand seulement : colonnes nullables.
-- discord_pickban_message_id : null tant qu'aucun lancement par le bot (un import peut passer un match en cours sans
-- lancement : pas de déroulé), '' après le lancement tant qu'aucun message n'est retenu (à poster), sinon l'identifiant.
ALTER TABLE "matches" ADD COLUMN "discord_pickban_message_id" text;
ALTER TABLE "users" ADD COLUMN "pickban_help_shown_at" timestamp with time zone;
