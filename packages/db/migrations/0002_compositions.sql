CREATE TABLE "game_players" (
	"organization_id" uuid NOT NULL,
	"match_id" uuid NOT NULL,
	"game_number" integer NOT NULL,
	"side" text NOT NULL,
	"user_id" uuid NOT NULL,
	"created_at" timestamp with time zone DEFAULT now() NOT NULL,
	CONSTRAINT "game_players_match_id_game_number_user_id_pk" PRIMARY KEY("match_id","game_number","user_id"),
	CONSTRAINT "game_players_side" CHECK ("side" IN ('A','B'))
);
--> statement-breakpoint
ALTER TABLE "game_players" ADD CONSTRAINT "game_players_organization_id_organizations_id_fk" FOREIGN KEY ("organization_id") REFERENCES "public"."organizations"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "game_players" ADD CONSTRAINT "game_players_user_id_users_id_fk" FOREIGN KEY ("user_id") REFERENCES "public"."users"("id") ON DELETE no action ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "game_players" ADD CONSTRAINT "game_players_match_id_game_number_games_match_id_number_fk" FOREIGN KEY ("match_id","game_number") REFERENCES "public"."games"("match_id","number") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
CREATE INDEX "game_players_user_id_index" ON "game_players" USING btree ("user_id");