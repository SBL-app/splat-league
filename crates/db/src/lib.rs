//! Accès PostgreSQL et services métier. Requêtes vérifiées à la compilation (`sqlx::query!`) contre
//! `DATABASE_URL`, ou contre le cache `.sqlx/` avec `SQLX_OFFLINE=true`.

pub mod admin;
pub mod bot_events;
pub mod closing;
pub mod crypto;
mod error;
pub mod import;
pub mod legacy;
pub mod legacy_claims;
pub mod match_scores;
pub mod models;
pub mod moves;
pub mod nintendo;
pub mod notices;
pub mod pickban;
pub mod placement;
pub mod players;
pub mod playoffs;
pub mod postponements;
pub mod preseason;
pub mod preseason_challenges;
pub mod preseason_placement;
pub mod preseason_weeks;
pub mod public;
pub mod reminders;
pub mod scores;
pub mod season;
pub mod second_seeding;
pub mod seeding;
pub mod slots;
pub mod staff_queue;
pub mod standings;
pub mod stats;
pub mod teams;
pub mod tournament;
pub mod week_config;
pub mod week_start;

pub use error::{Error, PlayoffsError, Result};
pub use models::*;

pub type Db = sqlx::PgPool;
/// Horodatage stocké en `timestamptz` (déréférence vers `jiff::Timestamp`).
pub type Ts = jiff_sqlx::Timestamp;
/// Date civile stockée en `date`.
pub type SqlDate = jiff_sqlx::Date;

/// Migrations embarquées. Jamais lancées au démarrage d'un service (SPEC §15) : seul le binaire de migration
/// ou `sqlx migrate run` les applique.
pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!();

/// État des migrations, pour `/healthz` : `expected` = migrations embarquées dans ce binaire,
/// `applied` = lignes réussies de `_sqlx_migrations`, `pending` = migrations embarquées pas encore appliquées.
/// Une migration appliquée inconnue de ce binaire (code précédent après une migration expand) n'est pas en attente.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct MigrationStatus {
    pub applied: usize,
    pub expected: usize,
    pub pending: usize,
}

/// `select 1` : la base répond.
pub async fn ping(db: &Db) -> Result<()> {
    sqlx::query("select 1").execute(db).await?;
    Ok(())
}

pub async fn migration_status(db: &Db) -> Result<MigrationStatus> {
    let applied: Vec<i64> = sqlx::query_scalar!("select version from _sqlx_migrations where success").fetch_all(db).await?;
    let expected: Vec<i64> = MIGRATOR.iter().filter(|m| m.migration_type.is_up_migration()).map(|m| m.version).collect();
    let pending = expected.iter().filter(|v| !applied.contains(v)).count();
    Ok(MigrationStatus { applied: applied.len(), expected: expected.len(), pending })
}

pub async fn connect(url: &str) -> Result<Db> {
    Ok(sqlx::postgres::PgPoolOptions::new().max_connections(10).connect(url).await?)
}

pub fn ts(t: jiff::Timestamp) -> Ts {
    Ts::from(t)
}
