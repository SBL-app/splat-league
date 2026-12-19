//! Règles de constat : fonctions pures `&LegacySnapshot -> Vec<Finding>` (sans base).

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use serde_json::Value;

use crate::decisions::Decisions;
use crate::legacy::LegacySnapshot;

mod matches;
mod rosters;
mod structure;
mod teams;

pub use structure::rank;
pub use teams::CaseMerge;

/// Un cas à remettre au propriétaire. Les champs de contexte contiennent des noms : jamais dans un journal.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Finding {
    pub key: String,
    pub reasons: Vec<String>,
    pub season: String,
    pub division: String,
    pub team1: String,
    pub team2: String,
    pub score: String,
    pub status: String,
    pub forfeit: String,
    pub details: String,
    /// Valeurs observées, recopiées dans le modèle de décisions pour détecter une décision périmée.
    pub expected: Value,
}

impl Finding {
    /// Seul `roster_over_8` est informatif.
    pub fn needs_decision(&self) -> bool {
        self.reasons != ["roster_over_8"]
    }

    pub fn has(&self, reason: &str) -> bool {
        self.reasons.iter().any(|r| r == reason)
    }
}

#[derive(Debug, Clone)]
pub struct NormGame {
    pub id: i64,
    pub division_id: Option<i64>,
    pub week: Option<i64>,
    pub team1: i64,
    pub team2: i64,
}

#[derive(Debug, Clone, Default)]
pub struct NormMember {
    pub captain: bool,
    pub joined_at: Option<String>,
}

/// Instantané normalisé que liront #51 et #52 : fusions appliquées, matchs exclus retirés.
#[derive(Debug, Clone, Default)]
pub struct Normalized {
    /// ancien `team.id` -> identifiant canonique (le plus petit du groupe).
    pub team_of: BTreeMap<i64, i64>,
    pub team_names: BTreeMap<i64, String>,
    pub games: Vec<NormGame>,
    /// (saison, équipe canonique).
    pub registrations: BTreeSet<(i64, i64)>,
    /// (équipe canonique, utilisateur) : uniquement les utilisateurs ayant un `discord_id`, dédoublonnés.
    pub members: BTreeMap<(i64, i64), NormMember>,
}

#[derive(Debug)]
pub struct Analysis {
    pub findings: Vec<Finding>,
    pub normalized: Normalized,
    pub merged_groups: usize,
    pub absorbed_teams: usize,
}

pub fn season_name(s: &LegacySnapshot, id: Option<i64>) -> String {
    s.seasons.iter().find(|x| Some(x.id) == id).map_or_else(|| "?".into(), |x| x.name.clone())
}

pub fn division_name(s: &LegacySnapshot, id: Option<i64>) -> String {
    s.divisions.iter().find(|x| Some(x.id) == id).map_or_else(|| "?".into(), |x| x.name.clone())
}

/// `decisions` : fusions et exclusions décidées, appliquées avant la détection des rosters.
pub fn analyze(s: &LegacySnapshot, decisions: Option<&Decisions>) -> Analysis {
    let (merge, mut findings) = teams::merge_by_case(s);
    findings.extend(matches::check(s, &merge));
    findings.extend(teams::near_duplicates(s, &merge));
    findings.extend(teams::without_match(s, &merge));
    findings.extend(structure::check(s));
    let normalized = normalize(s, &merge, decisions);
    findings.extend(rosters::check(s, &normalized));
    findings.sort_by(|a, b| a.key.cmp(&b.key));
    Analysis { findings, normalized, merged_groups: merge.groups, absorbed_teams: merge.absorbed }
}

fn normalize(s: &LegacySnapshot, merge: &CaseMerge, decisions: Option<&Decisions>) -> Normalized {
    let mut canon = merge.canon.clone();
    let mut names = merge.names.clone();
    let decided = |prefix: &str, id: i64| decisions.and_then(|d| d.decisions.get(&format!("{prefix}:{id}")));

    // Fusions décidées de quasi-doublons (`team-near:<a>-<b>`, `merge`, `keep_name_of`).
    for (key, d) in decisions.iter().flat_map(|d| d.decisions.iter()) {
        let Some(pair) = key.strip_prefix("team-near:") else { continue };
        let Some((a, b)) = pair.split_once('-').and_then(|(a, b)| Some((a.parse::<i64>().ok()?, b.parse::<i64>().ok()?))) else {
            continue;
        };
        let keep = d.fields.get("keep_name_of").and_then(Value::as_i64);
        if d.action.as_deref() != Some("merge") || ![Some(a), Some(b)].contains(&keep) {
            continue;
        }
        let (Some(&ra), Some(&rb)) = (canon.get(&a), canon.get(&b)) else { continue };
        if ra == rb {
            continue;
        }
        let name = names[&canon[&keep.unwrap_or(a)]].clone();
        let (new, old) = (ra.min(rb), ra.max(rb));
        canon.values_mut().filter(|v| **v == old).for_each(|v| *v = new);
        names.remove(&old);
        names.insert(new, name);
    }

    let mut n = Normalized { team_names: names, ..Default::default() };
    for g in &s.games {
        let d = decided("match", g.id);
        if d.is_some_and(|d| d.action.as_deref() == Some("exclude")) {
            continue;
        }
        let field = |k: &str| d.and_then(|d| d.fields.get(k)).and_then(Value::as_i64);
        let c = |t: &i64| canon.get(t).copied().unwrap_or(*t);
        n.games.push(NormGame {
            id: g.id,
            division_id: field("division").or(g.division_id),
            week: field("week").or(g.week),
            team1: c(&g.team1_id),
            team2: c(&g.team2_id),
        });
    }
    for r in &s.registrations {
        if let Some(&c) = canon.get(&r.team_id) {
            n.registrations.insert((r.season_id, c));
        }
    }
    for m in &s.members {
        let has_discord = s.users.iter().any(|u| u.id == m.user_id && u.discord_id.is_some());
        let (Some(&c), true) = (canon.get(&m.team_id), has_discord) else { continue };
        // Capitaine de n'importe quelle équipe du groupe fusionné.
        let team_captain = s.teams.iter().any(|t| canon.get(&t.id) == Some(&c) && t.captain_user_id == Some(m.user_id));
        let e = n.members.entry((c, m.user_id)).or_default();
        e.captain |= m.role == "captain" || team_captain;
        e.joined_at = match (e.joined_at.take(), m.joined_at.clone()) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
    }
    n.team_of = canon;
    n
}
