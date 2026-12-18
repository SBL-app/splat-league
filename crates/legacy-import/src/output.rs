//! Sorties du mode à blanc : 4 fichiers (+ `problemes.json` avec `--decisions`) hors dépôt, droits `0700` / `0600`.

use std::collections::BTreeMap;
use std::fs::{self, DirBuilder, OpenOptions, Permissions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

use anyhow::{Result, bail};
use serde::Serialize;
use serde_json::json;

use crate::check::{Analysis, Finding};
use crate::decisions::Problem;
use crate::legacy::LegacySnapshot;

/// Comptes uniquement : ni nom ni identifiant. C'est aussi tout ce que le binaire écrit sur sa sortie standard.
#[derive(Debug, Serialize)]
pub struct Summary {
    pub lignes_lues: BTreeMap<String, i64>,
    pub tables_absentes: Vec<String>,
    pub constats_par_code: BTreeMap<String, usize>,
    pub groupes_fusionnes_casse: usize,
    pub equipes_absorbees: usize,
    pub utilisateurs_sans_discord_id: usize,
    pub team_member_ecartes: usize,
    pub winner_incoherents: usize,
    pub team_stat_ties_positifs: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problemes_decisions: Option<BTreeMap<String, usize>>,
}

pub fn summarize(s: &LegacySnapshot, a: &Analysis, problems: Option<&[Problem]>) -> Summary {
    let mut by_code = BTreeMap::new();
    for r in a.findings.iter().flat_map(|f| &f.reasons) {
        *by_code.entry(r.clone()).or_default() += 1;
    }
    let has_discord = |id: i64| s.users.iter().any(|u| u.id == id && u.discord_id.is_some());
    let winner_mismatch = |g: &crate::legacy::Game| {
        let derived = g.score1.zip(g.score2).and_then(|(a, b)| (a != b).then_some(if a > b { 1 } else { 2 }));
        g.winner.is_some_and(|w| derived != Some(w))
    };
    Summary {
        lignes_lues: s.rows_read.clone(),
        tables_absentes: s.absent_tables.clone(),
        constats_par_code: by_code,
        groupes_fusionnes_casse: a.merged_groups,
        equipes_absorbees: a.absorbed_teams,
        utilisateurs_sans_discord_id: s.users.iter().filter(|u| u.discord_id.is_none()).count(),
        team_member_ecartes: s.members.iter().filter(|m| !has_discord(m.user_id)).count(),
        winner_incoherents: s.games.iter().filter(|g| winner_mismatch(g)).count(),
        team_stat_ties_positifs: s.team_stat_ties.iter().filter(|t| **t > 0).count(),
        problemes_decisions: problems.map(|p| {
            let mut m = BTreeMap::new();
            for x in p {
                *m.entry(x.code.to_string()).or_default() += 1;
            }
            m
        }),
    }
}

/// Chemin absolu : `realpath`, ou celui du plus proche parent existant suivi du reste. `..` non résolu : refusé.
fn resolve(p: &Path) -> Result<PathBuf> {
    let abs = std::path::absolute(p)?;
    let mut tail = vec![];
    let mut cur = abs.as_path();
    loop {
        if let Ok(real) = cur.canonicalize() {
            return Ok(tail.iter().rev().fold(real, |acc, c| acc.join(c)));
        }
        match (cur.file_name(), cur.parent()) {
            (Some(name), Some(parent)) if !cur.components().any(|c| c == Component::ParentDir) => {
                tail.push(name.to_owned());
                cur = parent;
            }
            _ => bail!("chemin de sortie non résolvable"),
        }
    }
}

/// Racine du workspace : premier parent de `CARGO_MANIFEST_DIR` dont le `Cargo.toml` déclare `[workspace]`.
fn workspace_root() -> Option<PathBuf> {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .find(|d| fs::read_to_string(d.join("Cargo.toml")).is_ok_and(|t| t.contains("[workspace]")))
        .and_then(|d| d.canonicalize().ok())
}

/// Refuse (erreur) un dossier de sortie situé dans le dépôt.
pub fn ensure_outside_repo(out: &Path) -> Result<PathBuf> {
    let resolved = resolve(out)?;
    if workspace_root().is_some_and(|root| resolved.starts_with(root)) {
        bail!("le dossier de sortie est dans le dépôt : les constats ne doivent jamais y être écrits");
    }
    Ok(resolved)
}

fn csv_field(v: &str) -> String {
    // Neutralise les formules des tableurs (=, +, -, @).
    let v = if v.starts_with(['=', '+', '-', '@']) { format!("'{v}") } else { v.to_string() };
    if v.contains([';', '"', '\n', '\r']) { format!("\"{}\"", v.replace('"', "\"\"")) } else { v }
}

fn csv(findings: &[Finding]) -> String {
    let mut s = String::from("cle;raisons;saison;division;equipe_1;equipe_2;score;statut_origine;forfait;details\n");
    for f in findings {
        let row = [
            &f.key,
            &f.reasons.join("|"),
            &f.season,
            &f.division,
            &f.team1,
            &f.team2,
            &f.score,
            &f.status,
            &f.forfeit,
            &f.details,
        ];
        s += &row.iter().map(|v| csv_field(v)).collect::<Vec<_>>().join(";");
        s.push('\n');
    }
    s
}

fn write_private(path: &Path, content: &str) -> Result<()> {
    let mut f = OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?;
    f.set_permissions(Permissions::from_mode(0o600))?;
    f.write_all(content.as_bytes())?;
    Ok(())
}

/// Écrit les fichiers dans `dir` (déjà validé hors dépôt) et renvoie leurs chemins.
pub fn write_all(dir: &Path, findings: &[Finding], summary: &Summary, problems: Option<&[Problem]>) -> Result<Vec<PathBuf>> {
    let model: serde_json::Map<_, _> = findings
        .iter()
        .filter(|f| f.needs_decision())
        .map(|f| (f.key.clone(), json!({ "expected": f.expected, "action": null })))
        .collect();
    let mut files = vec![
        ("non-conformites.csv", csv(findings)),
        ("non-conformites.json", serde_json::to_string_pretty(findings)?),
        ("decisions.modele.json", serde_json::to_string_pretty(&json!({ "version": 1, "decisions": model }))?),
        ("resume.json", serde_json::to_string_pretty(summary)?),
    ];
    if let Some(p) = problems {
        files.push(("problemes.json", serde_json::to_string_pretty(p)?));
    }
    write_files(dir, files)
}

/// Crée `dir` (déjà validé hors dépôt) en `0700` et y écrit les fichiers en `0600`. Renvoie leurs chemins.
pub fn write_files(dir: &Path, files: Vec<(&str, String)>) -> Result<Vec<PathBuf>> {
    DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    fs::set_permissions(dir, Permissions::from_mode(0o700))?;
    files
        .into_iter()
        .map(|(name, content)| {
            let path = dir.join(name);
            write_private(&path, &content).map(|()| path)
        })
        .collect()
}
