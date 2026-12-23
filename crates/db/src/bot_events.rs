//! File d'événements site -> bot (SPEC §15). Le site écrit dans la transaction métier, le bot consomme.

use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::{Db, Result, Ts, ts};

/// Tous les `kind` que les services enfilent : le bot doit avoir un gestionnaire pour chacun
/// (test `crates/bot/tests/registry.rs` ; les tests db vérifient que rien d'autre n'est émis).
pub const KINDS: &[&str] = &[
    "division.created",
    "division.renamed",
    "match.result_final",
    "move.pending_staff",
    "postponement.pending_staff",
    "dispute.opened",
    "match.staff_decision",
    "move.approved",
    "season.tie_detected",
    "slot.proposed",
    "slot.accepted",
    "match.scheduled_by_staff",
    "match.score_submitted",
    "postponement.requested",
    "postponement.answered",
    "postponement.decided",
    "match.deadline_applied",
    "match.import_divergent",
    "team.no_nintendo_link",
    "challenge.created",
    "challenge.accepted",
    "preseason.draft_ready",
    "preseason.deadline_changed",
    "preseason.minimum_unreachable",
    "preseason.matches_not_played",
    "match.replaced",
];

/// D'où vient une action de capitaine : le bot a déjà écrit dans le fil, le gestionnaire de l'événement ne le refait pas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Bot,
    Site,
}

impl Origin {
    /// Valeur du champ `origin` des charges utiles.
    pub fn as_str(self) -> &'static str {
        match self {
            Origin::Bot => "bot",
            Origin::Site => "site",
        }
    }
}

/// Tentatives avant abandon (`failed_at`).
pub const MAX_ATTEMPTS: i32 = 5;

/// Événements connus. Vide pour l'instant : chaque ticket consommateur y ajoute sa variante.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", content = "payload")]
pub enum BotEvent {}

/// Ligne de la file, `payload` non typé : le gestionnaire du `kind` le décode.
#[derive(Debug, Clone)]
pub struct BotEventRow {
    pub id: Uuid,
    pub organization_id: Uuid,
    pub kind: String,
    pub payload: serde_json::Value,
    pub attempts: i32,
}

/// À appeler dans la transaction de l'écriture métier : l'événement existe si et seulement si elle a eu lieu.
pub async fn enqueue_bot_event(
    tx: &mut PgConnection,
    organization_id: Uuid,
    kind: &str,
    payload: &serde_json::Value,
) -> Result<Uuid> {
    Ok(sqlx::query_scalar!(
        "insert into bot_events (organization_id, kind, payload) values ($1, $2, $3) returning id",
        organization_id,
        kind,
        payload
    )
    .fetch_one(tx)
    .await?)
}

/// Événements non traités, non abandonnés et disponibles à `now` (délai de reprise écoulé), du plus ancien au plus récent.
pub async fn claim_bot_events(db: &Db, limit: i64, now: jiff::Timestamp) -> Result<Vec<BotEventRow>> {
    Ok(sqlx::query_as!(
        BotEventRow,
        "select id, organization_id, kind, payload, attempts from bot_events
         where processed_at is null and failed_at is null and available_at <= $2
         order by created_at, id limit $1",
        limit,
        ts(now) as Ts
    )
    .fetch_all(db)
    .await?)
}

pub async fn mark_bot_event_done(db: &Db, id: Uuid, now: jiff::Timestamp) -> Result<()> {
    sqlx::query!("update bot_events set processed_at = $2 where id = $1", id, ts(now) as Ts).execute(db).await?;
    Ok(())
}

/// Une tentative de plus, relance après 30 s × 2^tentatives déjà faites (30 s, 1 min, 2 min, 4 min) ; à `MAX_ATTEMPTS`,
/// l'événement est abandonné (jamais relu, gardé pour diagnostic).
pub async fn mark_bot_event_failed(db: &Db, id: Uuid, error: &str, now: jiff::Timestamp) -> Result<()> {
    sqlx::query!(
        "update bot_events set attempts = attempts + 1, last_error = $2,
                available_at = $3::timestamptz + interval '30 seconds' * power(2, attempts),
                failed_at = case when attempts + 1 >= $4 then $3::timestamptz end
         where id = $1",
        id,
        error,
        ts(now) as Ts,
        MAX_ATTEMPTS
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Message déjà posté pour cet événement (garde d'idempotence des gestionnaires qui écrivent dans un fil).
pub async fn event_message(db: &Db, id: Uuid) -> Result<Option<String>> {
    Ok(sqlx::query_scalar!("select discord_message_id from bot_events where id = $1", id).fetch_one(db).await?)
}

pub async fn set_event_message(db: &Db, id: Uuid, message_id: &str) -> Result<()> {
    sqlx::query!("update bot_events set discord_message_id = $2 where id = $1", id, message_id).execute(db).await?;
    Ok(())
}

/// Abandon immédiat (pas de gestionnaire : réessayer ne changerait rien).
pub async fn abandon_bot_event(db: &Db, id: Uuid, error: &str, now: jiff::Timestamp) -> Result<()> {
    sqlx::query!(
        "update bot_events set attempts = attempts + 1, last_error = $2, failed_at = $3 where id = $1",
        id,
        error,
        ts(now) as Ts
    )
    .execute(db)
    .await?;
    Ok(())
}
