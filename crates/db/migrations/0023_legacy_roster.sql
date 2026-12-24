-- Joueurs des saisons jouées sur l'ancienne plateforme : un pseudo, aucun compte Discord. Table à part de
-- `roster_entries` : ces lignes ne comptent ni dans les effectifs, ni dans les mentions du bot. Remplie par
-- `etl players`, jamais par l'application. Ajout seulement.
SET LOCAL lock_timeout = '5s';
CREATE TABLE "legacy_roster" (
	"id" uuid PRIMARY KEY DEFAULT gen_random_uuid() NOT NULL,
	"organization_id" uuid NOT NULL REFERENCES "organizations"("id") ON DELETE cascade,
	"season_team_id" uuid NOT NULL REFERENCES "season_teams"("id") ON DELETE cascade,
	"legacy_player_id" integer NOT NULL,
	"name" text NOT NULL,
	"is_captain" boolean DEFAULT false NOT NULL,
	"created_at" timestamp with time zone DEFAULT now() NOT NULL,
	CONSTRAINT "legacy_roster_season_team_id_legacy_player_id_unique" UNIQUE("season_team_id","legacy_player_id")
);
