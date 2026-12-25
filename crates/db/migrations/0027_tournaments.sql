-- Tournois (#266) : une ligne de `seasons` sans phase régulière, avec une seule division qui porte le tableau. Ajout
-- seulement : les saisons existantes gardent leur type par défaut.
SET LOCAL lock_timeout = '5s';
CREATE TYPE "public"."season_kind" AS ENUM('season', 'tournament');
ALTER TABLE "seasons" ADD COLUMN "kind" "season_kind" DEFAULT 'season' NOT NULL;
-- Un tournoi se joue à tout nombre d'équipes. Les 4, 6 ou 8 équipes des playoffs d'une division sont contrôlées par le service.
ALTER TABLE "divisions" DROP CONSTRAINT "divisions_playoff_teams";
ALTER TABLE "divisions" ADD CONSTRAINT "divisions_playoff_teams" CHECK ("playoff_teams" BETWEEN 3 AND 64);
