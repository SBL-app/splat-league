//! `etl dry-run --out <dossier> [--decisions <fichier>]` : lit une copie de l'ancienne base (`LEGACY_DATABASE_URL`),
//! écrit les constats hors dépôt. Sortie standard : uniquement `resume.json` et les chemins écrits.
//! Codes de sortie : 0 conforme, 1 problèmes dans les décisions, 2 erreur (aussi : `--out` dans le dépôt).
//!
//! `etl import --decisions <fichier> --out <dossier> --guild-id <id> --organization-name <nom> --league-name <nom>` :
//! importe la copie dans la nouvelle base (`DATABASE_URL`) en une transaction (#51). Sortie standard : uniquement les
//! comptes et les chemins écrits. Codes de sortie : 0 importé, 1 échec pendant l'écriture (ROLLBACK, rien n'est
//! écrit), 2 précondition non remplie ou erreur avant l'écriture.
//!
//! `etl report --decisions <fichier> --correspondance <out>/correspondance.csv --out <dossier>` : classements finaux
//! ancienne production / recalcul / nouvelle base (#53), lus dans les deux bases. Écrit `classements.md` et
//! `classements.json` ; sortie standard : uniquement des comptes et les chemins écrits. Codes de sortie : 0 tous les
//! écarts expliqués, 1 au moins un `NON_EXPLIQUE` ou un classement N incalculable, 2 erreur.
//!
//! `etl players --guild-id <id> --mode <dry-run|write>` : après `import`, reprend les joueurs sans compte Discord de
//! l'ancienne base (`legacy_roster`). `dry-run` annule tout. Sortie standard : uniquement des comptes. Codes de sortie :
//! 0 fait, 2 erreur (rien n'est écrit), notamment `PLAYERS_ALREADY_IMPORTED`.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result, anyhow, bail};
use splat_legacy_import::import::{Failure, Mapping, Params, import};
use splat_legacy_import::legacy::LegacySnapshot;
use splat_legacy_import::{check, decisions, legacy::read, output, players, report};
use sqlx::Connection;

const USAGE: &str = "usage : etl dry-run --out <dossier> [--decisions <fichier>]\n        \
                     etl import --decisions <fichier> --out <dossier> --guild-id <id> --organization-name <nom> --league-name <nom>\n        \
                     etl report --decisions <fichier> --correspondance <fichier> --out <dossier>\n        \
                     etl players --guild-id <id> --mode <dry-run|write>";

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("erreur : {e}");
            ExitCode::from(2)
        }
    }
}

async fn connect_legacy() -> Result<sqlx::PgConnection> {
    let url = std::env::var("LEGACY_DATABASE_URL").map_err(|_| anyhow!("variable LEGACY_DATABASE_URL absente"))?;
    // Jamais le détail de l'erreur : il pourrait refléter l'URL.
    sqlx::PgConnection::connect(&url).await.map_err(|_| anyhow!("connexion à LEGACY_DATABASE_URL impossible"))
}

async fn read_legacy() -> Result<LegacySnapshot> {
    let mut conn = connect_legacy().await?;
    read::read_snapshot(&mut conn).await.context("lecture de la copie")
}

fn read_decisions(path: &PathBuf) -> Result<decisions::Decisions> {
    decisions::parse(&std::fs::read(path).context("fichier de décisions illisible")?)
}

async fn run() -> Result<u8> {
    let mut args = std::env::args().skip(1);
    let command = args.next();
    let mut flags = BTreeMap::new();
    while let Some(flag) = args.next() {
        flags.insert(flag, args.next().ok_or_else(|| anyhow!(USAGE))?);
    }
    let allowed: &[&str] = match command.as_deref() {
        Some("dry-run") => &["--out", "--decisions"],
        Some("import") => &["--out", "--decisions", "--guild-id", "--organization-name", "--league-name"],
        Some("report") => &["--out", "--decisions", "--correspondance"],
        Some("players") => &["--guild-id", "--mode"],
        _ => bail!(USAGE),
    };
    if flags.keys().any(|f| !allowed.contains(&f.as_str())) {
        bail!(USAGE);
    }
    let mut take = |f: &str| flags.remove(f).ok_or_else(|| anyhow!(USAGE));
    if command.as_deref() == Some("players") {
        let write = match take("--mode")?.as_str() {
            "write" => true,
            "dry-run" => false,
            _ => bail!(USAGE),
        };
        return run_players(&take("--guild-id")?, write).await;
    }
    let out = output::ensure_outside_repo(&PathBuf::from(take("--out")?))?;
    if command.as_deref() == Some("import") {
        let decisions_path = PathBuf::from(take("--decisions")?);
        let params = Params {
            guild_id: take("--guild-id")?,
            organization_name: take("--organization-name")?,
            league_name: take("--league-name")?,
        };
        return run_import(out, &decisions_path, &params).await;
    }
    if command.as_deref() == Some("report") {
        let decisions_path = PathBuf::from(take("--decisions")?);
        let correspondance = PathBuf::from(take("--correspondance")?);
        return run_report(out, &decisions_path, &correspondance).await;
    }
    let decisions_path = take("--decisions").ok().map(PathBuf::from);

    let snapshot = read_legacy().await?;
    let parsed = decisions_path.as_ref().map(read_decisions).transpose()?;
    let analysis = check::analyze(&snapshot, parsed.as_ref());
    let problems = parsed.as_ref().map(|d| decisions::validate(&analysis.findings, &snapshot, d));
    let summary = output::summarize(&snapshot, &analysis, problems.as_deref());
    let files = output::write_all(&out, &analysis.findings, &summary, problems.as_deref())?;

    println!("{}", serde_json::to_string_pretty(&summary)?);
    files.iter().for_each(|f| println!("écrit : {}", f.display()));
    Ok(u8::from(problems.is_some_and(|p| !p.is_empty())))
}

async fn connect_target() -> Result<sqlx::PgPool> {
    let url = std::env::var("DATABASE_URL").map_err(|_| anyhow!("variable DATABASE_URL absente"))?;
    splat_db::connect(&url).await.map_err(|_| anyhow!("connexion à DATABASE_URL impossible"))
}

/// `correspondance.csv` écrit par `etl import` : `table;ancien_id;nouvel_uuid`.
fn read_mapping(path: &PathBuf) -> Result<Mapping> {
    let text = std::fs::read_to_string(path).context("fichier de correspondance illisible")?;
    let mut mapping = vec![];
    for (i, line) in text.lines().enumerate().skip(1) {
        let bad = || anyhow!("fichier de correspondance invalide (ligne {})", i + 1);
        let mut parts = line.split(';');
        let table = parts.next().ok_or_else(bad)?;
        let table = ["user", "season", "division", "team", "match"].into_iter().find(|t| *t == table).ok_or_else(bad)?;
        let old = parts.next().and_then(|v| v.parse().ok()).ok_or_else(bad)?;
        let new = parts.next().and_then(|v| v.parse().ok()).ok_or_else(bad)?;
        mapping.push((table, old, new));
    }
    Ok(mapping)
}

async fn run_report(out: PathBuf, decisions_path: &PathBuf, correspondance: &PathBuf) -> Result<u8> {
    let parsed = read_decisions(decisions_path)?;
    let mapping = read_mapping(correspondance)?;
    let snapshot = read_legacy().await?;
    let target = connect_target().await?;
    let rep = report::report(&target, &snapshot, &parsed, &mapping).await?;
    let summary = rep.summary();
    let files = vec![("classements.md", report::markdown(&rep)), ("classements.json", serde_json::to_string_pretty(&rep)?)];
    println!("{}", serde_json::to_string_pretty(&summary)?);
    output::write_files(&out, files)?.iter().for_each(|f| println!("écrit : {}", f.display()));
    Ok(u8::from(rep.blocking()))
}

async fn run_players(guild_id: &str, write: bool) -> Result<u8> {
    let legacy = players::read_players(&mut connect_legacy().await?).await.context("lecture de la copie")?;
    let counts = players::import_players(&connect_target().await?, &legacy, guild_id, write).await?;
    println!("{}", serde_json::to_string_pretty(&counts)?);
    println!("{}", if write { "écrit" } else { "à blanc : rien n'est écrit" });
    Ok(0)
}

async fn run_import(out: PathBuf, decisions_path: &PathBuf, params: &Params) -> Result<u8> {
    let parsed = read_decisions(decisions_path)?;
    let snapshot = read_legacy().await?;
    let target = connect_target().await?;

    let (files, code) = match import(&target, &snapshot, &parsed, params).await {
        Ok(imported) => {
            let mut csv = String::from("table;ancien_id;nouvel_uuid\n");
            for (table, old, new) in &imported.mapping {
                csv += &format!("{table};{old};{new}\n");
            }
            let comptages = serde_json::to_string_pretty(&imported.counts)?;
            println!("{comptages}");
            (vec![("correspondance.csv", csv), ("comptages.json", comptages)], 0)
        }
        Err(Failure::Precondition { code, problems }) => {
            eprintln!("précondition non remplie : {code}");
            let files =
                if problems.is_empty() { vec![] } else { vec![("problemes.json", serde_json::to_string_pretty(&problems)?)] };
            (files, 2)
        }
        Err(Failure::Counts(counts)) => {
            eprintln!("contrôle de comptage en échec : ROLLBACK, rien n'est écrit");
            let comptages = serde_json::to_string_pretty(&counts)?;
            println!("{comptages}");
            (vec![("comptages.json", comptages)], 1)
        }
        Err(Failure::Error(e)) => {
            eprintln!("erreur : {e} ; ROLLBACK, rien n'est écrit");
            (vec![], 1)
        }
    };
    output::write_files(&out, files)?.iter().for_each(|f| println!("écrit : {}", f.display()));
    Ok(code)
}
