//! Accès PostgreSQL et services métier. Requêtes vérifiées à la compilation (`sqlx::query!`) contre
//! `DATABASE_URL`, ou contre le cache `.sqlx/` avec `SQLX_OFFLINE=true`.

pub mod admin;
pub mod bot_events;
pub mod closing;
pub mod crypto;
mod error;
pub mod import;
pub mod legacy;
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
pub mod preseason_placement;
pub mod public;
pub mod reminders;
pub mod scores;
pub mod season;
pub mod slots;
pub mod staff_queue;
pub mod standings;
pub mod stats;
pub mod teams;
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

pub async fn connect(url: &str) -> Result<Db> {
    Ok(sqlx::postgres::PgPoolOptions::new().max_connections(10).connect(url).await?)
}

pub fn ts(t: jiff::Timestamp) -> Ts {
    Ts::from(t)
}
