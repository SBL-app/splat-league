-- File d'événements site -> bot (SPEC §15, #83). Expand seulement.
CREATE TABLE "bot_events" (
	"id" uuid PRIMARY KEY DEFAULT gen_random_uuid() NOT NULL,
	"organization_id" uuid NOT NULL REFERENCES "organizations"("id"),
	"kind" text NOT NULL,
	"payload" jsonb NOT NULL,
	"created_at" timestamp with time zone DEFAULT clock_timestamp() NOT NULL,
	"processed_at" timestamp with time zone,
	"attempts" integer DEFAULT 0 NOT NULL,
	"available_at" timestamp with time zone DEFAULT clock_timestamp() NOT NULL,
	"last_error" text,
	"failed_at" timestamp with time zone
);

CREATE INDEX "bot_events_pending_idx" ON "bot_events" ("created_at") WHERE "processed_at" IS NULL AND "failed_at" IS NULL;
