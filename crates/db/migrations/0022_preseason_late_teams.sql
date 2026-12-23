-- Équipe ajoutée au premier seeding une fois celui-ci figé (#241) : sa place reste modifiable jusqu'à la publication de
-- son premier match, celle d'une équipe du seeding initial jamais. Les équipes déjà insérées restent figées. Ajout seulement.
SET LOCAL lock_timeout = '5s';
ALTER TABLE "season_teams" ADD COLUMN "preseason_late" boolean DEFAULT false NOT NULL;
