ALTER TABLE "matches" ADD COLUMN "historical_score_a" integer;
ALTER TABLE "matches" ADD COLUMN "historical_score_b" integer;
COMMENT ON COLUMN "matches"."historical_score_a" IS 'Score repris de l''ancienne plateforme, sans manches (#46). Jamais écrit par l''application.';
COMMENT ON COLUMN "matches"."historical_score_b" IS 'Score repris de l''ancienne plateforme, sans manches (#46). Jamais écrit par l''application.';
ALTER TABLE "matches" ADD CONSTRAINT "matches_historical_score_pair" CHECK (("historical_score_a" IS NULL) = ("historical_score_b" IS NULL));
ALTER TABLE "matches" ADD CONSTRAINT "matches_historical_score_values" CHECK ("historical_score_a" IS NULL OR ("historical_score_a" >= 0 AND "historical_score_b" >= 0 AND "historical_score_a" <> "historical_score_b"));
ALTER TABLE "matches" ADD CONSTRAINT "matches_historical_score_status" CHECK ("historical_score_a" IS NULL OR "status" = 'validated');
