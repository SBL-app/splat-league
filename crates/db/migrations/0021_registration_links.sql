-- Inscriptions de pré-saison (#242, SPEC §5 et §16). Ajout seulement : ignoré par le code précédent.
SET LOCAL lock_timeout = '5s';
-- Lien d'inscription exceptionnel, à usage unique, créé par un admin après la fermeture. Annulé = ligne supprimée.
CREATE TABLE "registration_links" (
	"id" uuid PRIMARY KEY DEFAULT gen_random_uuid() NOT NULL,
	"organization_id" uuid NOT NULL REFERENCES "organizations"("id") ON DELETE cascade,
	"season_id" uuid NOT NULL REFERENCES "seasons"("id") ON DELETE cascade,
	"token" text NOT NULL UNIQUE,
	"created_by" uuid NOT NULL REFERENCES "users"("id"),
	"created_at" timestamp with time zone DEFAULT now() NOT NULL,
	"expires_at" timestamp with time zone NOT NULL,
	"used_at" timestamp with time zone
);
CREATE INDEX "registration_links_season_id_index" ON "registration_links" ("season_id");
-- Avertissement « minimum de matchs hors d'atteinte » enfilé : une seule fois par équipe.
ALTER TABLE "season_teams" ADD COLUMN "preseason_min_warned_at" timestamp with time zone;
