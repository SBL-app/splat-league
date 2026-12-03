CREATE TABLE "imported_battles" (
	"organization_id" uuid NOT NULL,
	"match_id" uuid NOT NULL,
	"battle_id" text NOT NULL,
	"source_user_id" uuid,
	"played_at" timestamp with time zone NOT NULL,
	"game_number" integer,
	"battle" jsonb NOT NULL,
	"raw" jsonb NOT NULL,
	"created_at" timestamp with time zone DEFAULT now() NOT NULL,
	CONSTRAINT "imported_battles_match_id_battle_id_pk" PRIMARY KEY("match_id","battle_id")
);
--> statement-breakpoint
CREATE TABLE "nintendo_links" (
	"user_id" uuid PRIMARY KEY NOT NULL,
	"session_token" text NOT NULL,
	"created_at" timestamp with time zone DEFAULT now() NOT NULL
);
--> statement-breakpoint
ALTER TABLE "disputes" ALTER COLUMN "opened_by" DROP NOT NULL;--> statement-breakpoint
ALTER TABLE "disputes" ADD COLUMN "details" jsonb;--> statement-breakpoint
ALTER TABLE "organizations" ADD COLUMN "import_required" boolean DEFAULT false NOT NULL;--> statement-breakpoint
ALTER TABLE "users" ADD COLUMN "npln_id" text;--> statement-breakpoint
ALTER TABLE "imported_battles" ADD CONSTRAINT "imported_battles_organization_id_organizations_id_fk" FOREIGN KEY ("organization_id") REFERENCES "public"."organizations"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "imported_battles" ADD CONSTRAINT "imported_battles_match_id_matches_id_fk" FOREIGN KEY ("match_id") REFERENCES "public"."matches"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "imported_battles" ADD CONSTRAINT "imported_battles_source_user_id_users_id_fk" FOREIGN KEY ("source_user_id") REFERENCES "public"."users"("id") ON DELETE set null ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "nintendo_links" ADD CONSTRAINT "nintendo_links_user_id_users_id_fk" FOREIGN KEY ("user_id") REFERENCES "public"."users"("id") ON DELETE cascade ON UPDATE no action;--> statement-breakpoint
ALTER TABLE "users" ADD CONSTRAINT "users_npln_id_unique" UNIQUE("npln_id");