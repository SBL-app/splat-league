//! Étape de déploiement explicite : applique les migrations embarquées sur DATABASE_URL puis s'arrête.
//! Les services (web, bot) ne migrent jamais au démarrage.

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let url = std::env::var("DATABASE_URL").map_err(|_| "Variable d'environnement manquante : DATABASE_URL")?;
    let db = splat_db::connect(&url).await?;
    splat_db::MIGRATOR.run(&db).await?;
    println!("Migrations appliquées ({}).", splat_db::MIGRATOR.iter().count());
    Ok(())
}
