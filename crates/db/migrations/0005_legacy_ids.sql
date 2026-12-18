-- Correspondance entre les anciens identifiants numériques et les uuid (redirections des anciennes adresses).
-- Remplie par l'import de l'ancienne base ; `new_id` n'a pas de clé étrangère : il vise une table selon `entity`.
CREATE TABLE "legacy_ids" (
	"organization_id" uuid NOT NULL,
	"entity" text NOT NULL,
	"legacy_id" integer NOT NULL,
	"new_id" uuid NOT NULL,
	"created_at" timestamp with time zone DEFAULT now() NOT NULL,
	CONSTRAINT "legacy_ids_organization_id_entity_legacy_id_pk" PRIMARY KEY("organization_id","entity","legacy_id"),
	CONSTRAINT "legacy_ids_entity" CHECK ("entity" IN ('season','division','team','user'))
);

ALTER TABLE "legacy_ids" ADD CONSTRAINT "legacy_ids_organization_id_organizations_id_fk" FOREIGN KEY ("organization_id") REFERENCES "public"."organizations"("id") ON DELETE cascade ON UPDATE no action;
