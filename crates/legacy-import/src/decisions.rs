//! Fichier de décisions du propriétaire (hors dépôt) : lecture et validation.
//! Aucun défaut : un constat qui exige une décision et n'en a pas est `missing`.

use std::collections::BTreeMap;

use anyhow::{Result, bail};
use jiff::civil::{Date, Weekday};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::check::Finding;
use crate::legacy::LegacySnapshot;

#[derive(Debug, Deserialize)]
pub struct Decisions {
    pub version: u32,
    pub decisions: BTreeMap<String, Decision>,
}

#[derive(Debug, Deserialize)]
pub struct Decision {
    pub expected: Option<Value>,
    pub action: Option<String>,
    /// Champs propres à l'action (`score`, `loser`, `week`, `division`, `rank`…).
    #[serde(flatten)]
    pub fields: Map<String, Value>,
}

/// Clé + code, jamais un nom.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Problem {
    pub key: String,
    pub code: &'static str,
}

pub fn parse(bytes: &[u8]) -> Result<Decisions> {
    // Pas le message de serde : il peut citer une valeur du fichier.
    let d: Decisions = serde_json::from_slice(bytes)
        .map_err(|e| anyhow::anyhow!("fichier de décisions invalide (ligne {}, colonne {})", e.line(), e.column()))?;
    if d.version != 1 {
        bail!("version de fichier de décisions non prise en charge : {}", d.version);
    }
    Ok(d)
}

pub fn validate(findings: &[Finding], snap: &LegacySnapshot, d: &Decisions) -> Vec<Problem> {
    let mut out = vec![];
    let mut problem = |key: &str, code| out.push(Problem { key: key.to_string(), code });
    for f in findings.iter().filter(|f| f.needs_decision()) {
        match d.decisions.get(&f.key).filter(|x| x.action.is_some()) {
            None => problem(&f.key, "missing"),
            Some(x) if x.expected.as_ref() != Some(&f.expected) => problem(&f.key, "stale"),
            Some(x) if check_action(f, x, snap).is_none() => problem(&f.key, "invalid"),
            Some(_) => {}
        }
    }
    for key in d.decisions.keys() {
        if !findings.iter().any(|f| f.needs_decision() && &f.key == key) {
            problem(key, "unknown_key");
        }
    }
    out
}

fn ints(v: &Value) -> Option<Vec<i64>> {
    v.as_array()?.iter().map(Value::as_i64).collect()
}

/// `Some(())` si l'action et ses champs sont conformes au tableau de #50.
fn check_action(f: &Finding, d: &Decision, snap: &LegacySnapshot) -> Option<()> {
    let action = d.action.as_deref()?;
    let fields = &d.fields;
    let only = |allowed: &[&str]| fields.keys().all(|k| allowed.contains(&k.as_str())).then_some(());
    let id_in = |v: Option<&Value>, ids: Vec<i64>| v?.as_i64().filter(|x| ids.contains(x)).map(|_| ());
    let (kind, _) = f.key.split_once(':')?;
    match kind {
        "match" => {
            if f.has("same_team") && action != "exclude" {
                return None;
            }
            match action {
                "exclude" => return only(&[]),
                "historical" => {
                    only(&["score", "week", "division"])?;
                    let s = ints(fields.get("score")?)?;
                    (s.len() == 2 && s.iter().all(|x| *x >= 0) && s[0] != s[1]).then_some(())?;
                }
                "forfeit" => {
                    only(&["loser", "week", "division"])?;
                    ["team1", "team2"].contains(&fields.get("loser")?.as_str()?).then_some(())?;
                }
                "unplayed" => only(&["week", "division"])?,
                _ => return None,
            }
            match fields.get("week") {
                Some(w) => (w.as_i64()? >= 1).then_some(())?,
                None => (!f.has("week_missing")).then_some(())?,
            }
            match fields.get("division") {
                Some(v) => {
                    let ids = snap.divisions.iter().filter(|d| d.season_id.is_some()).map(|d| d.id).collect();
                    id_in(Some(v), ids)
                }
                None => (!f.has("division_missing")).then_some(()),
            }
        }
        "team-case" => {
            if action != "keep_separate" {
                return None;
            }
            only(&["rename"])?;
            let Some(r) = fields.get("rename") else { return Some(()) };
            let teams = f.expected.get("teams")?.as_object()?;
            r.as_object()?
                .iter()
                .all(|(k, v)| teams.contains_key(k) && v.as_str().is_some_and(|n| !n.trim().is_empty()))
                .then_some(())
        }
        "team-near" => match action {
            "keep_separate" => only(&[]),
            "merge" => {
                only(&["keep_name_of"])?;
                (!f.expected.get("same_season")?.as_bool()?).then_some(())?;
                let ids = f.expected.get("teams")?.as_object()?.keys().filter_map(|k| k.parse().ok()).collect();
                id_in(fields.get("keep_name_of"), ids)
            }
            _ => None,
        },
        "team" => {
            matches!(action, "import" | "exclude").then_some(())?;
            only(&[])
        }
        "division" => {
            (action == "set_rank").then_some(())?;
            only(&["rank"])?;
            (fields.get("rank")?.as_i64()? >= 1).then_some(())
        }
        "season" => {
            (action == "set_first_monday").then_some(())?;
            only(&["first_monday"])?;
            let date: Date = fields.get("first_monday")?.as_str()?.parse().ok()?;
            (date.weekday() == Weekday::Monday).then_some(())
        }
        "season-team" => {
            (action == "set_division").then_some(())?;
            only(&["division"])?;
            id_in(fields.get("division"), ints(f.expected.get("divisions")?)?)
        }
        "roster" => {
            (action == "keep_in").then_some(())?;
            only(&["team"])?;
            id_in(fields.get("team"), ints(f.expected.get("teams")?)?)
        }
        _ => None,
    }
}
