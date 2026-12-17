//! Cycle d'import SplatNet 3. Seule l'implémentation réelle du client (nxapi-znca-api, jeton `f`)
//! parle au réseau ; elle n'existe pas encore (worker non déployé), les tests utilisent un client factice.

use jiff::{SignedDuration, Timestamp};
use splat_db::Db;
use splat_db::crypto::decrypt_token;
use splat_db::import::{FetchedBattle, ImportOutcome, apply_import, load_import_context, matches_in_import_window};
use uuid::Uuid;

/// Période du worker : un cycle toutes les 5 minutes.
pub const CYCLE: SignedDuration = SignedDuration::from_mins(5);

pub trait SplatNetClient {
    /// Dernières parties privées (50 max côté SplatNet) du joueur lié, normalisées + JSON brut.
    fn fetch_private_battles(&self, session_token: &str) -> impl Future<Output = Result<Vec<FetchedBattle>, String>>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CycleOutcome {
    Import(ImportOutcome),
    NoLinkedPlayer,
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
    let fetched = client.fetch_private_battles(&token).await?;
    let outcome = apply_import(db, &ctx, source.user_id, &fetched).await.map_err(|e| e.to_string())?;
    Ok(CycleOutcome::Import(outcome))
}
