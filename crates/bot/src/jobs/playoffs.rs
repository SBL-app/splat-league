//! Tour suivant des playoffs (#201) : couvre tous les chemins de validation (confirmation, validation automatique,
//! import, forfait, staff). Idempotente : `advance_playoffs` ne fait rien tant que le tour courant n'est pas décidé.

use super::JobCtx;

pub async fn run(ctx: JobCtx) -> anyhow::Result<()> {
    let mut failed = 0;
    for division in splat_db::playoffs::divisions_in_playoffs(&ctx.db).await? {
        match splat_db::playoffs::advance_playoffs(&ctx.db, division).await {
            Ok(0) => {}
            Ok(n) => tracing::info!("division {division} : tour de playoffs suivant créé ({n} match(s))"),
            Err(e) => {
                tracing::warn!("division {division} : avancement des playoffs en échec : {e}");
                failed += 1;
            }
        }
    }
    anyhow::ensure!(failed == 0, "{failed} division(s) en échec");
    Ok(())
}
