-- Classement publié à l'époque par la plateforme d'origine d'une saison passée. Affiché tel quel, jamais recalculé : ses
-- règles diffèrent de SPEC §10 (match nul, forfait sans manches comptées). Jamais écrit par l'application.
SET LOCAL lock_timeout = '5s';
CREATE TABLE "historical_standings" (
	"season_team_id" uuid PRIMARY KEY NOT NULL REFERENCES "season_teams"("id") ON DELETE cascade,
	"organization_id" uuid NOT NULL REFERENCES "organizations"("id") ON DELETE cascade,
	"rank" integer NOT NULL,
	"played" integer NOT NULL,
	"wins" integer NOT NULL,
	"draws" integer NOT NULL,
	"losses" integer NOT NULL,
	"forfeits" integer NOT NULL,
	"points" integer NOT NULL,
	"games_won" integer NOT NULL,
	"games_lost" integer NOT NULL,
	"created_at" timestamp with time zone DEFAULT now() NOT NULL,
	CONSTRAINT "historical_standings_rank" CHECK ("rank" >= 1),
	CONSTRAINT "historical_standings_played" CHECK ("played" = "wins" + "draws" + "losses" + "forfeits")
);
