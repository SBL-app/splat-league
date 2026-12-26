//! Cycle d'import SplatNet 3. Seule l'implémentation réelle du client ([`splatnet::NxapiClient`]) parle au réseau ;
//! les tests du cycle utilisent un client factice.

pub mod splatnet;

use jiff::{SignedDuration, Timestamp};
use splat_db::Db;
use splat_db::crypto::decrypt_token;
use splat_db::import::{FetchedBattle, ImportOutcome, apply_import, load_import_context, matches_in_import_window};
use splat_db::nintendo::unlink_nintendo;
use uuid::Uuid;

/// Période du worker : un cycle par minute, donc une lecture par minute et par match. Pas moins : les outils existants s'y
/// tiennent, et les conditions de nxapi demandent une fréquence limitée (`docs/production/import-splatnet.md`).
pub const CYCLE: SignedDuration = SignedDuration::from_mins(1);

pub trait SplatNetClient {
    /// Parties privées du joueur lié jouées depuis `since` (parmi les 50 dernières côté SplatNet), normalisées + JSON brut.
    fn fetch_private_battles(
        &self,
        session_token: &str,
        since: Timestamp,
    ) -> impl Future<Output = Result<Vec<FetchedBattle>, FetchError>>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchError {
    /// `session_token` expiré ou révoqué par le joueur (`invalid_grant`).
    Revoked,
    Other(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CycleOutcome {
    Import(ImportOutcome),
    NoLinkedPlayer,
    /// Jeton du joueur expiré ou révoqué : liaison supprimée.
    LinkRevoked(Uuid),
    Error(String),
}

/// Un cycle d'import : pour chaque match dans sa fenêtre, prend un joueur lié de l'une des deux équipes
/// (rotation d'un cycle à l'autre) et importe ses parties privées. Un match en échec n'arrête pas les autres.
pub async fn run_import_cycle(
    db: &Db,
    client: &impl SplatNetClient,
    key: &[u8],
    now: Timestamp,
) -> splat_db::Result<Vec<(Uuid, CycleOutcome)>> {
    let mut results = Vec::new();
    for match_id in matches_in_import_window(db, now).await? {
        let outcome = import_one(db, client, key, now, match_id).await.unwrap_or_else(CycleOutcome::Error);
        results.push((match_id, outcome));
    }
    Ok(results)
}

async fn import_one(
    db: &Db,
    client: &impl SplatNetClient,
    key: &[u8],
    now: Timestamp,
    match_id: Uuid,
) -> Result<CycleOutcome, String> {
    let ctx = load_import_context(db, match_id).await.map_err(|e| e.to_string())?;
    if ctx.sources.is_empty() {
        return Ok(CycleOutcome::NoLinkedPlayer);
    }
    let cycle = now.as_millisecond().div_euclid(CYCLE.as_millis() as i64);
    let source = &ctx.sources[cycle.rem_euclid(ctx.sources.len() as i64) as usize];
    let token = decrypt_token(key, &source.sealed_token).map_err(|e| e.to_string())?;
    let fetched = match client.fetch_private_battles(&token, ctx.scheduled_at).await {
        Ok(fetched) => fetched,
        Err(FetchError::Revoked) => {
            // Exigé par nxapi ; alerte l'équipe si elle n'a plus de joueur lié et que l'import est obligatoire.
            unlink_nintendo(db, source.user_id).await.map_err(|e| e.to_string())?;
            return Ok(CycleOutcome::LinkRevoked(source.user_id));
        }
        Err(FetchError::Other(e)) => return Err(e),
    };
    let outcome = apply_import(db, &ctx, source.user_id, &fetched).await.map_err(|e| e.to_string())?;
    Ok(CycleOutcome::Import(outcome))
}
