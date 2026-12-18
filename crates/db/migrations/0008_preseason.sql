-- Pré-saison en rondes suisses (#6, #20) : énumérations et colonnes. Expand seulement.
-- Les CHECK qui comparent aux nouvelles valeurs d'énumération sont dans 0009 : PostgreSQL interdit d'utiliser
-- une valeur ajoutée par ALTER TYPE ... ADD VALUE dans la même transaction.
CREATE TYPE "public"."division_kind" AS ENUM('division', 'preseason');
ALTER TYPE "public"."week_kind" ADD VALUE 'preseason';
ALTER TYPE "public"."match_kind" ADD VALUE 'preseason';
ALTER TYPE "public"."match_status" ADD VALUE 'not_played';

-- Conteneur technique de la pré-saison : une ligne de `divisions` non classée (rank = 0).
ALTER TABLE "divisions" ADD COLUMN "kind" "division_kind" DEFAULT 'division' NOT NULL;

-- Configuration (NULL = pré-saison désactivée ; pas de booléen « enabled » : une seule source de vérité).
ALTER TABLE "seasons" ADD COLUMN "preseason_rounds" integer;
ALTER TABLE "seasons" ADD COLUMN "preseason_first_monday" date;
ALTER TABLE "seasons" ADD COLUMN "preseason_required" boolean DEFAULT false NOT NULL;
ALTER TABLE "seasons" ADD COLUMN "preseason_min_matches" integer;
ALTER TABLE "seasons" ADD CONSTRAINT "seasons_preseason_rounds" CHECK ("preseason_rounds" IS NULL OR "preseason_rounds" >= 1);
ALTER TABLE "seasons" ADD CONSTRAINT "seasons_preseason_coherence" CHECK (("preseason_rounds" IS NULL) = ("preseason_first_monday" IS NULL) AND ("preseason_rounds" IS NOT NULL OR NOT "preseason_required"));
ALTER TABLE "seasons" ADD CONSTRAINT "seasons_preseason_min_matches" CHECK ("preseason_min_matches" IS NULL OR ("preseason_min_matches" >= 0 AND "preseason_min_matches" <= "preseason_rounds"));
ALTER TABLE "seasons" ADD CONSTRAINT "seasons_preseason_before_regular" CHECK ("preseason_first_monday" IS NULL OR "preseason_first_monday" < "first_monday");

-- Forçage d'éligibilité par le staff (#6 US 19).
ALTER TABLE "season_teams" ADD COLUMN "preseason_forced" boolean DEFAULT false NOT NULL;
ALTER TABLE "season_teams" ADD COLUMN "preseason_forced_by" uuid REFERENCES "users"("id");
ALTER TABLE "season_teams" ADD COLUMN "preseason_forced_at" timestamp with time zone;
ALTER TABLE "season_teams" ADD CONSTRAINT "season_teams_preseason_forced" CHECK ("preseason_forced" = ("preseason_forced_at" IS NOT NULL));

-- Un bye n'a pas d'adversaire : il ne peut pas être une ligne de `matches`. Au plus un par équipe (#6 US 7).
CREATE TABLE "preseason_byes" (
	"id" uuid PRIMARY KEY DEFAULT gen_random_uuid() NOT NULL,
	"organization_id" uuid NOT NULL REFERENCES "organizations"("id") ON DELETE cascade,
	"week_id" uuid NOT NULL REFERENCES "weeks"("id") ON DELETE cascade,
	"season_team_id" uuid NOT NULL REFERENCES "season_teams"("id") ON DELETE cascade,
	"created_at" timestamp with time zone DEFAULT now() NOT NULL,
	CONSTRAINT "preseason_byes_week_id_season_team_id_unique" UNIQUE("week_id","season_team_id"),
	CONSTRAINT "preseason_byes_season_team_id_unique" UNIQUE("season_team_id")
);
