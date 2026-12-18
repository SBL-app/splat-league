mod common;

use common::Seed;
use splat_db::legacy::{LegacyEntity::*, resolve_legacy_id};
use sqlx::PgPool;
use uuid::Uuid;

#[sqlx::test]
async fn resolution_des_anciens_identifiants(db: PgPool) {
    let a = Seed::with_guild(db.clone(), "g1").await;
    let b = Seed::with_guild(db.clone(), "g2").await;
    let (season, team) = (Uuid::new_v4(), Uuid::new_v4());
    for (entity, new_id) in [("season", season), ("team", team)] {
        sqlx::query("insert into legacy_ids (organization_id, entity, legacy_id, new_id) values ($1, $2, 7, $3)")
            .bind(a.org)
            .bind(entity)
            .bind(new_id)
            .execute(&db)
            .await
            .unwrap();
    }
    assert_eq!(resolve_legacy_id(&db, a.org, Season, 7).await.unwrap(), Some(season));
    assert_eq!(resolve_legacy_id(&db, a.org, Team, 7).await.unwrap(), Some(team));
    assert_eq!(resolve_legacy_id(&db, a.org, Season, 8).await.unwrap(), None);
    assert_eq!(resolve_legacy_id(&db, a.org, Division, 7).await.unwrap(), None);
    assert_eq!(resolve_legacy_id(&db, b.org, Season, 7).await.unwrap(), None);
    let bad = sqlx::query("insert into legacy_ids (organization_id, entity, legacy_id, new_id) values ($1, 'autre', 1, $2)")
        .bind(a.org)
        .bind(season)
        .execute(&db)
        .await;
    assert!(bad.is_err(), "entité hors liste refusée");
}
