//! Validation automatique des scores 24 h après la saisie (SPEC §10). L'annonce vient de l'événement du service (#91).

use super::JobCtx;

pub async fn run(ctx: JobCtx) -> anyhow::Result<()> {
    let validated = splat_db::scores::auto_validate_scores(&ctx.db, ctx.now).await?;
    if !validated.is_empty() {
        tracing::info!("{} score(s) validé(s) automatiquement", validated.len());
    }
    Ok(())
}
