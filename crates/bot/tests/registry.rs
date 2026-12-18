use std::sync::Arc;

use poise::serenity_prelude as serenity;
use splat_db::bot_events::KINDS;
use sqlx::PgPool;

/// Chaque `kind` émis par les services a un gestionnaire dans le registre construit comme en production.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn tous_les_kinds_emis_ont_un_gestionnaire(db: PgPool) {
    let handlers = splat_bot::event_registry(&db, Arc::new(serenity::Http::new("token")), "https://ligue.test");
    let missing: Vec<_> = KINDS.iter().filter(|k| !handlers.contains_key(*k)).collect();
    assert!(missing.is_empty(), "kinds sans gestionnaire : {missing:?}");
}
