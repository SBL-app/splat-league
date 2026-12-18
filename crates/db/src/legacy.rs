//! Anciens identifiants numériques → uuid (redirections des anciennes adresses).

use uuid::Uuid;

use crate::{Db, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LegacyEntity {
    Season,
    Division,
    Team,
    User,
}

impl LegacyEntity {
    pub fn as_str(self) -> &'static str {
        match self {
            LegacyEntity::Season => "season",
            LegacyEntity::Division => "division",
            LegacyEntity::Team => "team",
            LegacyEntity::User => "user",
        }
    }
}

/// Uuid correspondant à un ancien identifiant dans l'organisation, `None` s'il est inconnu.
pub async fn resolve_legacy_id(db: &Db, organization_id: Uuid, entity: LegacyEntity, legacy_id: i32) -> Result<Option<Uuid>> {
    Ok(sqlx::query_scalar!(
        "select new_id from legacy_ids where organization_id = $1 and entity = $2 and legacy_id = $3",
        organization_id,
        entity.as_str(),
        legacy_id
    )
    .fetch_optional(db)
    .await?)
}
