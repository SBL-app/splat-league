-- Contraintes qui utilisent les valeurs d'énumération ajoutées par 0008 (#20).
-- Remplacement (non destructif pour les données) de `divisions_rank`, élargie au conteneur de pré-saison.
-- Avec l'unicité (season_id, rank) : au plus un conteneur de pré-saison par saison.
ALTER TABLE "divisions" DROP CONSTRAINT "divisions_rank";
ALTER TABLE "divisions" ADD CONSTRAINT "divisions_rank" CHECK (("kind" = 'division' AND "rank" >= 1) OR ("kind" = 'preseason' AND "rank" = 0));
ALTER TABLE "divisions" ADD CONSTRAINT "divisions_preseason_no_playoffs" CHECK ("kind" <> 'preseason' OR "playoff_teams" IS NULL);
