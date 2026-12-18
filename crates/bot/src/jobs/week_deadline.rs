//! Échéance de fin de semaine (SPEC §8) : report automatique, forfait ou décision staff.
//! Idempotente : un match traité change de statut ou de semaine, `apply_deadline` ne le reprend pas.
// ponytail: aucune annonce Discord (le ticket n'en précise pas) ; la ferait un `bot_events` écrit dans la transaction
// d'`apply_deadline`, à ajouter avec le gestionnaire.

use super::JobCtx;

pub async fn run(ctx: JobCtx) -> anyhow::Result<()> {
    let mut failed = 0;
    for id in splat_db::postponements::matches_past_deadline(&ctx.db, ctx.now).await? {
        match splat_db::postponements::apply_deadline(&ctx.db, id, ctx.now).await {
            Ok(Some(outcome)) => tracing::info!("échéance du match {id} : {outcome:?}"),
            Ok(None) => {}
            Err(e) => {
                tracing::warn!("échéance du match {id} en échec : {e}");
                failed += 1;
            }
        }
    }
    anyhow::ensure!(failed == 0, "{failed} match(s) en échec");
    Ok(())
}
