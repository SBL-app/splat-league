//! Pré-saison (#27) : ronde suivante générée le lundi 00:00 (US 8), matchs « non joués » à l'échéance (US 11).
//! Idempotentes par l'état en base : une ronde générée n'est plus due, un match « non joué » n'est plus repris.

use splat_db::Error;
use splat_db::preseason::{GenerateOpts, due_preseason_rounds, generate_preseason_round};

use super::JobCtx;

pub async fn round(ctx: JobCtx) -> anyhow::Result<()> {
    let mut failed = 0;
    for (season, index) in due_preseason_rounds(&ctx.db, ctx.now).await? {
        match generate_preseason_round(&ctx.db, season, index, GenerateOpts::default()).await {
            Ok(r) => tracing::info!("pré-saison {season} : ronde {index} générée ({} match(s))", r.matches),
            // Une génération concurrente (staff) est passée entre la lecture et l'écriture.
            Err(Error::PreseasonRoundExists) => {}
            Err(e) => {
                tracing::warn!("pré-saison {season} : ronde {index} en échec : {e}");
                failed += 1;
            }
        }
    }
    anyhow::ensure!(failed == 0, "{failed} ronde(s) en échec");
    Ok(())
}

pub async fn deadline(ctx: JobCtx) -> anyhow::Result<()> {
    let mut failed = 0;
    for id in splat_db::postponements::preseason_matches_past_deadline(&ctx.db, ctx.now).await? {
        if let Err(e) = splat_db::postponements::apply_deadline(&ctx.db, id, ctx.now).await {
            tracing::warn!("échéance du match de pré-saison {id} en échec : {e}");
            failed += 1;
        }
    }
    anyhow::ensure!(failed == 0, "{failed} match(s) en échec");
    Ok(())
}
