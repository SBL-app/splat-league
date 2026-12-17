ALTER TYPE "public"."match_kind" ADD VALUE 'playoff';
ALTER TYPE "public"."week_kind" ADD VALUE 'playoff';
ALTER TABLE "divisions" ADD COLUMN "playoff_teams" integer;
ALTER TABLE "matches" ADD COLUMN "playoff_round" integer;
ALTER TABLE "matches" ADD COLUMN "playoff_position" integer;
ALTER TABLE "matches" ADD CONSTRAINT "matches_division_id_playoff_round_playoff_position_unique" UNIQUE("division_id","playoff_round","playoff_position");
ALTER TABLE "divisions" ADD CONSTRAINT "divisions_playoff_teams" CHECK ("divisions"."playoff_teams" IN (2, 4, 8));
ALTER TABLE "matches" ADD CONSTRAINT "matches_playoff_slot" CHECK (("matches"."kind"::text = 'playoff') = ("matches"."playoff_round" IS NOT NULL AND "matches"."playoff_position" IS NOT NULL));