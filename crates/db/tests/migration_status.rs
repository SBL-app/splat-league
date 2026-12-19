//! `migration_status` : base à jour, migration manquante, migration inconnue de ce binaire (#40).

use splat_db::{MIGRATOR, MigrationStatus, migration_status};
use sqlx::PgPool;

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn base_a_jour_puis_migration_manquante(db: PgPool) {
    let n = MIGRATOR.iter().count();
    assert_eq!(migration_status(&db).await.unwrap(), MigrationStatus { applied: n, expected: n, pending: 0 });

    sqlx::query("delete from _sqlx_migrations where version = (select max(version) from _sqlx_migrations)")
        .execute(&db)
        .await
        .unwrap();
    assert_eq!(migration_status(&db).await.unwrap(), MigrationStatus { applied: n - 1, expected: n, pending: 1 });

    // Migration appliquée par une version plus récente : le binaire courant n'a rien en attente.
    sqlx::query("insert into _sqlx_migrations (version, description, success, checksum, execution_time) values (99999999, 'future', true, '', 0)")
        .execute(&db)
        .await
        .unwrap();
    assert_eq!(migration_status(&db).await.unwrap().pending, 1);
}
