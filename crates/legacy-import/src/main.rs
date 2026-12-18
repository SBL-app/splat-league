//! `etl dry-run --out <dossier> [--decisions <fichier>]` : lit une copie de l'ancienne base (`LEGACY_DATABASE_URL`),
//! écrit les constats hors dépôt. Sortie standard : uniquement `resume.json` et les chemins écrits.
//! Codes de sortie : 0 conforme, 1 problèmes dans les décisions, 2 erreur (aussi : `--out` dans le dépôt).

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result, anyhow, bail};
use splat_legacy_import::{check, decisions, legacy::read, output};
use sqlx::Connection;

const USAGE: &str = "usage : etl dry-run --out <dossier> [--decisions <fichier>]";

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

async fn run() -> Result<u8> {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some("dry-run") {
        bail!(USAGE);
    }
    let (mut out, mut decisions_path) = (None, None);
    while let Some(flag) = args.next() {
        let value = args.next().map(PathBuf::from).ok_or_else(|| anyhow!(USAGE))?;
        match flag.as_str() {
            "--out" => out = Some(value),
            "--decisions" => decisions_path = Some(value),
            _ => bail!(USAGE),
        }
    }
    let out = output::ensure_outside_repo(&out.ok_or_else(|| anyhow!(USAGE))?)?;
    let url = std::env::var("LEGACY_DATABASE_URL").map_err(|_| anyhow!("variable LEGACY_DATABASE_URL absente"))?;
    // Jamais le détail de l'erreur : il pourrait refléter l'URL.
    let mut conn = sqlx::PgConnection::connect(&url).await.map_err(|_| anyhow!("connexion à LEGACY_DATABASE_URL impossible"))?;
    let snapshot = read::read_snapshot(&mut conn).await.context("lecture de la copie")?;

    let parsed = decisions_path
        .map(|p| {
            let bytes = std::fs::read(&p).context("fichier de décisions illisible")?;
            decisions::parse(&bytes)
        })
        .transpose()?;
    let analysis = check::analyze(&snapshot, parsed.as_ref());
    let problems = parsed.as_ref().map(|d| decisions::validate(&analysis.findings, &snapshot, d));
    let summary = output::summarize(&snapshot, &analysis, problems.as_deref());
    let files = output::write_all(&out, &analysis.findings, &summary, problems.as_deref())?;

    println!("{}", serde_json::to_string_pretty(&summary)?);
    files.iter().for_each(|f| println!("écrit : {}", f.display()));
    Ok(u8::from(problems.is_some_and(|p| !p.is_empty())))
}
