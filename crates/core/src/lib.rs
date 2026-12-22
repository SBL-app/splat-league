//! Règles métier pures : aucune entrée/sortie, aucune base. Partagées par le site, le bot et le worker.

pub mod import;
pub mod pickban;
pub mod playoffs;
pub mod postpone;
pub mod preseason;
pub mod roster;
pub mod schedule;
pub mod score;
pub mod splatoon;
pub mod standings;
pub mod swiss;
mod tiebreak;
pub mod time;

pub use score::{Game, Side, WINS_NEEDED};
pub use splatoon::{Mode, StageId};
