//! Binaire `etl` : refus d'une sortie dans le dépôt, fichiers écrits, sortie standard sans donnée.
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use sqlx::PgPool;

const SECRET: &str = "s3cr3t-pass";

fn etl(url: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_etl")).arg("dry-run").args(args).env("LEGACY_DATABASE_URL", url).output().unwrap()
}

fn mode(p: &Path) -> u32 {
    std::fs::metadata(p).unwrap().permissions().mode() & 0o777
}

#[test]
fn out_dans_le_depot_refuse() {
    let inside: PathBuf = Path::new(env!("CARGO_MANIFEST_DIR")).join("sortie-interdite/sous-dossier");
    let o = etl(&format!("postgres://u:{SECRET}@127.0.0.1:1/x"), &["--out", inside.to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(2));
    assert!(!inside.exists() && !inside.parent().unwrap().exists());
    // Détour par `..` : toujours dans le dépôt, ou refusé.
    let sneaky = inside.join("../../../../crates/x");
    assert_eq!(etl("postgres://u@127.0.0.1:1/x", &["--out", sneaky.to_str().unwrap()]).status.code(), Some(2));
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(!err.contains(SECRET));
}

#[sqlx::test(migrations = false)]
async fn dry_run_ecrit_les_fichiers_sans_rien_divulguer(pool: PgPool) {
    sqlx::raw_sql(include_str!("legacy-schema.sql")).execute(&pool).await.unwrap();
    let db = pool.connect_options().get_database().unwrap().to_string();
    let base = std::env::var("DATABASE_URL").unwrap();
    let url = format!("{}/{db}", base.rsplit_once('/').unwrap().0);
    let dir = std::env::temp_dir().join(format!("etl-test-{}-{db}", std::process::id()));

    let o = etl(&url, &["--out", dir.to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(0), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(mode(&dir), 0o700);
    for f in ["non-conformites.csv", "non-conformites.json", "decisions.modele.json", "resume.json"] {
        assert_eq!(mode(&dir.join(f)), 0o600, "{f}");
    }
    assert!(!dir.join("problemes.json").exists());
    let csv = std::fs::read_to_string(dir.join("non-conformites.csv")).unwrap();
    assert!(csv.starts_with("cle;raisons;saison;") && csv.contains("match:3;draw;"));

    // Modèle non rempli : `missing` partout, code de sortie 1. Les chemins écrits sont sur la sortie, pas les noms.
    let model = dir.join("decisions.modele.json");
    let o2 = etl(&url, &["--out", dir.to_str().unwrap(), "--decisions", model.to_str().unwrap()]);
    assert_eq!(o2.status.code(), Some(1));
    let problems = std::fs::read_to_string(dir.join("problemes.json")).unwrap();
    assert!(problems.contains("\"missing\"") && !problems.contains("Alpha"));

    for out in [&o, &o2] {
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        for secret in [
            "Alpha",
            "alpha",
            "Beta",
            "Zeta",
            "Gamma",
            "Delta",
            "Saison",
            "Division",
            "PseudoSecret",
            "joueur_",
            "987654321000000111",
            "postgres://",
            "match:",
            "team:",
        ] {
            assert!(!text.contains(secret), "la sortie contient {secret:?}");
        }
        assert!(text.contains("lignes_lues"));
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
