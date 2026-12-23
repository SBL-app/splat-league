//! Pré-saison (SPEC §16) : brouillon de la semaine généré le lundi 00:00, matchs « non joués » à l'échéance (US 11).
//! Idempotentes par l'état en base : une semaine avec un brouillon, même vide, n'est plus due ; un match « non joué »
//! n'est plus repris. Le staff est prévenu par `preseason.draft_ready`, enfilé avec le brouillon, et par
//! `preseason.matches_not_played`, une fois toutes les échéances du tour appliquées.

use splat_db::preseason::{create_preseason, due_week_drafts, generate_due_draft, preseasons_to_create};
use splat_db::preseason_placement::warn_unreachable_minimum;

use super::JobCtx;

pub async fn draft(ctx: JobCtx) -> anyhow::Result<()> {
    let mut failed = 0;
    for season in preseasons_to_create(&ctx.db, ctx.now).await? {
        if let Err(e) = create_preseason(&ctx.db, season).await {
            tracing::warn!("pré-saison {season} : création en échec : {e}");
            failed += 1;
        }
    }
    for (season, index) in due_week_drafts(&ctx.db, ctx.now).await? {
        match generate_due_draft(&ctx.db, season, index, ctx.now).await {
            Ok(Some(d)) if d.matches == 0 => {
                tracing::warn!("pré-saison {season} : pas de brouillon en semaine {index} : {}", d.warnings.join(" ; "));
            }
            Ok(Some(d)) => tracing::info!("pré-saison {season} : brouillon de la semaine {index} ({} match(s))", d.matches),
            // L'admin est passé entre la lecture et l'écriture, ou cette cause d'échec est déjà signalée au staff.
            Ok(None) => {}
            Err(e) => {
                tracing::warn!("pré-saison {season} : brouillon de la semaine {index} en échec : {e}");
                failed += 1;
            }
        }
    }
    anyhow::ensure!(failed == 0, "{failed} brouillon(s) en échec");
    Ok(())
}

/// Après l'échéance et le brouillon : un match « non joué » ne compte plus parmi les matchs restants.
pub async fn minimum(ctx: JobCtx) -> anyhow::Result<()> {
    let warned = warn_unreachable_minimum(&ctx.db, ctx.now).await?;
    if warned > 0 {
        tracing::info!("pré-saison : {warned} équipe(s) ne peuvent plus atteindre le minimum de matchs");
    }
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
    // Un échec est réessayé au tour suivant : le message attend, pour partir en une fois avec la liste complète.
    anyhow::ensure!(failed == 0, "{failed} match(s) en échec");
    let reported = splat_db::postponements::report_not_played(&ctx.db).await?;
    if reported > 0 {
        tracing::info!("pré-saison : {reported} match(s) non joué(s) signalé(s) au staff");
    }
    Ok(())
}
