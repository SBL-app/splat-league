-- Services de seeding et brouillons de pré-saison (#223, SPEC §16). Compatible avec le code précédent : une colonne
-- nullable et une fonction qu'il ignore, et une contrainte levée qu'il respecte de lui-même.
SET LOCAL lock_timeout = '5s';

-- Un second repos est permis une fois que toutes les équipes en ont eu un. Aucune donnée n'est touchée. Le code
-- précédent écarte déjà les équipes reposées dans son appariement : la contrainte n'était qu'un filet.
-- L'unicité (semaine, équipe) reste. Entre cette migration et le redémarrage des services, l'ancien code n'a donc plus
-- ce filet et pourrait en théorie poser un second repos : accepté, aucune pré-saison n'est en cours en production.
ALTER TABLE "preseason_byes" DROP CONSTRAINT "preseason_byes_season_team_id_unique";

-- Brouillon généré (même vide, faute d'appariement) : la tâche du bot ne le refait pas après un redémarrage.
ALTER TABLE "weeks" ADD COLUMN "drafted_at" timestamp with time zone;
ALTER TABLE "weeks" ADD CONSTRAINT "weeks_drafted_preseason" CHECK ("drafted_at" IS NULL OR "kind" = 'preseason');

-- Règle de visibilité unique : un match de pré-saison est visible des joueurs s'il est libre ou si sa semaine est
-- publiée. Toute lecture ou action non réservée au staff filtre avec elle.
CREATE FUNCTION "public"."match_visible"(m "public"."matches") RETURNS boolean LANGUAGE sql STABLE
RETURN m."kind" <> 'preseason' OR m."preseason_origin" IS NOT DISTINCT FROM 'free'
  OR EXISTS (SELECT 1 FROM "public"."weeks" w WHERE w."id" = m."week_id" AND w."published_at" IS NOT NULL);
