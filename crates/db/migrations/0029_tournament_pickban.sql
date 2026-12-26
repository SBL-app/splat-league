-- Tournois (#266) : phase à partir de laquelle les matchs se jouent en pick/ban, avant en cartes imposées. NULL : jamais.
-- Valeurs : `splat_core::playoffs::PickbanFrom`. Ajout seulement.
SET LOCAL lock_timeout = '5s';
ALTER TABLE "seasons" ADD COLUMN "pickban_from" text;
ALTER TABLE "seasons" ADD CONSTRAINT "seasons_pickban_from" CHECK ("pickban_from" IN ('all', 'eighths', 'quarters', 'semis', 'final'));
