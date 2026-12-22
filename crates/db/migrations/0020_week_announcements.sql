-- Annonce d'une semaine en plusieurs messages (#225) : une ligne par match annoncé, avec le message qui le porte. Permet
-- de reprendre une annonce interrompue et de corriger le message après un échange d'adversaires. Ajout seulement.
SET LOCAL lock_timeout = '5s';
CREATE TABLE "week_announcements" (
	"id" uuid PRIMARY KEY DEFAULT gen_random_uuid() NOT NULL,
	"organization_id" uuid NOT NULL REFERENCES "organizations"("id") ON DELETE cascade,
	"week_id" uuid NOT NULL REFERENCES "weeks"("id") ON DELETE cascade,
	-- NULL : ligne de l'équipe au repos.
	"match_id" uuid REFERENCES "matches"("id") ON DELETE cascade,
	-- NULL : annoncé avant cette migration, message inconnu.
	"message_id" text,
	CONSTRAINT "week_announcements_week_id_match_id_unique" UNIQUE NULLS NOT DISTINCT ("week_id","match_id")
);
-- Semaines déjà annoncées : leurs matchs ne le seront pas une seconde fois.
INSERT INTO "week_announcements" ("organization_id", "week_id", "match_id")
SELECT m."organization_id", m."week_id", m."id" FROM "matches" m JOIN "weeks" w ON w."id" = m."week_id"
WHERE w."announced_at" IS NOT NULL AND m."discord_thread_id" IS NOT NULL;
