-- « C'était moi » : un compte revendique un joueur de l'ancienne plateforme, le staff valide. Affichage seulement :
-- une demande acceptée ne crée ni entrée de roster, ni droit de capitaine. Ajout seulement.
SET LOCAL lock_timeout = '5s';
CREATE TYPE "legacy_claim_status" AS ENUM('pending', 'approved', 'rejected');
CREATE TABLE "legacy_claims" (
	"id" uuid PRIMARY KEY DEFAULT gen_random_uuid() NOT NULL,
	"organization_id" uuid NOT NULL REFERENCES "organizations"("id") ON DELETE cascade,
	-- `legacy_roster.legacy_player_id` : la demande vaut pour toutes les saisons de cet ancien joueur.
	"legacy_player_id" integer NOT NULL,
	"user_id" uuid NOT NULL REFERENCES "users"("id"),
	"status" "legacy_claim_status" DEFAULT 'pending' NOT NULL,
	"decided_by" uuid REFERENCES "users"("id"),
	"decided_at" timestamp with time zone,
	"created_at" timestamp with time zone DEFAULT now() NOT NULL,
	CONSTRAINT "legacy_claims_player_user_unique" UNIQUE("organization_id","legacy_player_id","user_id")
);
-- Un ancien joueur appartient à un seul compte.
CREATE UNIQUE INDEX "legacy_claims_approved_player" ON "legacy_claims" ("organization_id","legacy_player_id") WHERE "status" = 'approved';
CREATE INDEX "legacy_claims_user_id_index" ON "legacy_claims" ("user_id");
