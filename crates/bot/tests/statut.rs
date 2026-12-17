use splat_bot::{NOT_CONFIGURED, status_reply};
use sqlx::PgPool;

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn organisation_et_version_ou_message_dedie(db: PgPool) {
    sqlx::query("insert into organizations (discord_guild_id, name) values ('g1', 'Ligue Test')").execute(&db).await.unwrap();
    let known = status_reply(&db, "g1", "1.2.3").await.unwrap();
    assert!(known.contains("Ligue Test") && known.contains("1.2.3"));
    assert_eq!(status_reply(&db, "inconnu", "dev").await.unwrap(), NOT_CONFIGURED);
}
