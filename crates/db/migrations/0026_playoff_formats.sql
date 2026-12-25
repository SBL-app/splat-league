-- Playoffs à 4, 6 ou 8 équipes, en élimination simple ou double (#264). Aucun écran ne permettait encore d'en créer :
-- seules les divisions reprises de Toornament en ont (4 équipes, élimination simple, match pour la 3e place), d'où le défaut.
SET LOCAL lock_timeout = '5s';
ALTER TABLE "divisions" DROP CONSTRAINT "divisions_playoff_teams";
ALTER TABLE "divisions" ADD CONSTRAINT "divisions_playoff_teams" CHECK ("playoff_teams" IN (4, 6, 8));
ALTER TABLE "divisions" ADD COLUMN "playoff_format" text DEFAULT 'single_third_place' NOT NULL;
ALTER TABLE "divisions" ADD CONSTRAINT "divisions_playoff_format" CHECK ("playoff_format" IN ('single', 'single_third_place', 'double', 'double_low_seeds'));
-- Place de qualification (1 = première), figée au démarrage des playoffs. NULL : non qualifiée, ou playoffs repris.
ALTER TABLE "season_teams" ADD COLUMN "playoff_seed" integer;
ALTER TABLE "season_teams" ADD CONSTRAINT "season_teams_playoff_seed" CHECK ("playoff_seed" >= 1);
