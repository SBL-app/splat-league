//! Garde-fou : aucun service ne migre au démarrage (SPEC.md §15, docs/production/migrations.md).
//! Seul le binaire `migrate` de `crates/db` appelle `MIGRATOR.run`.

use std::{fs, path::Path};

fn scan(dir: &Path, hits: &mut Vec<String>) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            scan(&path, hits);
        } else if path.extension().is_some_and(|e| e == "rs") {
            let src = fs::read_to_string(&path).unwrap();
            for pat in ["MIGRATOR.run", "sqlx::migrate"] {
                if src.contains(pat) {
                    hits.push(format!("{} référence `{pat}`", path.display()));
                }
            }
        }
    }
}

#[test]
fn les_services_ne_migrent_pas_au_demarrage() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut hits = Vec::new();
    for service in ["web", "bot", "worker"] {
        scan(&crates.join(service).join("src"), &mut hits);
    }
    assert!(hits.is_empty(), "migration au démarrage interdite (docs/production/migrations.md) :\n{}", hits.join("\n"));
}
