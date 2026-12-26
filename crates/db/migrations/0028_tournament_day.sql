-- Tournois joués à la suite, le même jour (#266) : jour et heure de début, et plus de nombre d'équipes maximum.
SET LOCAL lock_timeout = '5s';
ALTER TABLE "seasons" ADD COLUMN "starts_at" timestamp with time zone;
-- Tournois créés avant cette colonne : 14:00, dans le fuseau de l'organisation.
UPDATE "seasons" s SET "starts_at" = (s."first_monday" + time '14:00') AT TIME ZONE o."timezone"
FROM "organizations" o WHERE o."id" = s."organization_id" AND s."kind" = 'tournament';
ALTER TABLE "seasons" ADD CONSTRAINT "seasons_tournament_starts_at" CHECK (("kind" = 'tournament') = ("starts_at" IS NOT NULL));
ALTER TABLE "divisions" DROP CONSTRAINT "divisions_playoff_teams";
ALTER TABLE "divisions" ADD CONSTRAINT "divisions_playoff_teams" CHECK ("playoff_teams" >= 3);
