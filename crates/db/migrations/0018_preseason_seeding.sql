-- Pré-saison par seeding (#222, SPEC §16, ADR 0004) : premier seeding, brouillons, origine et intention des matchs,
-- défis de match libre. Expand seulement : colonnes nullables, ignorées par le code des rondes suisses.
-- Une transaction longue tient un verrou : échouer (le déploiement s'arrête) plutôt que bloquer le site.
SET LOCAL lock_timeout = '5s';
CREATE TYPE "public"."match_origin" AS ENUM('proposed', 'free');
CREATE TYPE "public"."match_intent" AS ENUM('confirm_level', 'test_limit');
CREATE TYPE "public"."challenge_status" AS ENUM('pending', 'accepted', 'declined', 'cancelled');

-- Place dans le premier seeding (1 = première), NULL = à placer. Unicité vérifiée en fin d'instruction, ou au commit
-- après SET CONSTRAINTS ... DEFERRED : réordonner ou insérer une équipe se fait en une transaction.
-- Une contrainte DEFERRABLE ne peut pas servir d'arbitre à ON CONFLICT : sur season_teams, toujours nommer la cible.
ALTER TABLE "season_teams" ADD COLUMN "preseason_seed" integer;
ALTER TABLE "season_teams" ADD CONSTRAINT "season_teams_preseason_seed" CHECK ("preseason_seed" >= 1);
ALTER TABLE "season_teams" ADD CONSTRAINT "season_teams_season_id_preseason_seed_unique" UNIQUE ("season_id","preseason_seed") DEFERRABLE INITIALLY IMMEDIATE;

-- Limites des divisions provisoires, sous forme d'effectifs (index 1 = D1) : {5,7} = places 1 à 5, puis 6 à 12.
-- Des effectifs positifs donnent toujours des limites croissantes. À l'écriture, leur somme doit valoir le nombre
-- d'équipes placées (règle entre deux tables, tenue par le service #223).
ALTER TABLE "seasons" ADD COLUMN "preseason_division_sizes" integer[];
ALTER TABLE "seasons" ADD CONSTRAINT "seasons_preseason_division_sizes" CHECK ("preseason_division_sizes" IS NULL OR (cardinality("preseason_division_sizes") >= 1 AND array_position("preseason_division_sizes", NULL) IS NULL AND 0 < ALL ("preseason_division_sizes")));
-- Gel du premier seeding (publication de la première semaine).
ALTER TABLE "seasons" ADD COLUMN "preseason_seeding_frozen_at" timestamp with time zone;
ALTER TABLE "seasons" ADD CONSTRAINT "seasons_preseason_seeding_frozen" CHECK ("preseason_seeding_frozen_at" IS NULL OR "preseason_division_sizes" IS NOT NULL);

-- Semaine de pré-saison : NULL = brouillon, réservé au staff. Toujours NULL pour les autres semaines.
ALTER TABLE "weeks" ADD COLUMN "published_at" timestamp with time zone;
ALTER TABLE "weeks" ADD CONSTRAINT "weeks_published_preseason" CHECK ("published_at" IS NULL OR "kind" = 'preseason');
-- Pas de pick/ban en pré-saison. `map_mode` vaut 'imposed' par défaut et aucun écran ne configure ces semaines.
ALTER TABLE "weeks" ADD CONSTRAINT "weeks_preseason_imposed" CHECK ("kind" <> 'preseason' OR "map_mode" = 'imposed');

-- Un match de pré-saison sans origine reste permis : le code des rondes suisses en crée encore.
ALTER TABLE "matches" ADD COLUMN "preseason_origin" "match_origin";
ALTER TABLE "matches" ADD COLUMN "preseason_intent" "match_intent";
ALTER TABLE "matches" ADD CONSTRAINT "matches_preseason_origin" CHECK ("preseason_origin" IS NULL OR "kind" = 'preseason');
-- Un match proposé a toujours une intention, les autres jamais.
ALTER TABLE "matches" ADD CONSTRAINT "matches_preseason_intent" CHECK (("preseason_origin" IS NOT DISTINCT FROM 'proposed') = ("preseason_intent" IS NOT NULL));

-- Défi de match libre d'une équipe à une autre.
CREATE TABLE "preseason_challenges" (
	"id" uuid PRIMARY KEY DEFAULT gen_random_uuid() NOT NULL,
	"organization_id" uuid NOT NULL REFERENCES "organizations"("id") ON DELETE cascade,
	"challenger_id" uuid NOT NULL REFERENCES "season_teams"("id") ON DELETE cascade,
	"challenged_id" uuid NOT NULL REFERENCES "season_teams"("id") ON DELETE cascade,
	"created_by" uuid NOT NULL REFERENCES "users"("id"),
	"status" "challenge_status" DEFAULT 'pending' NOT NULL,
	"created_at" timestamp with time zone DEFAULT now() NOT NULL,
	"decided_at" timestamp with time zone,
	CONSTRAINT "preseason_challenges_distinct_teams" CHECK ("challenger_id" <> "challenged_id"),
	CONSTRAINT "preseason_challenges_decided" CHECK (("status" = 'pending') = ("decided_at" IS NULL))
);
-- Au plus un défi en attente entre deux équipes, quel que soit le sens.
CREATE UNIQUE INDEX "preseason_challenges_pending_pair" ON "preseason_challenges" (LEAST("challenger_id","challenged_id"), GREATEST("challenger_id","challenged_id")) WHERE "status" = 'pending';
