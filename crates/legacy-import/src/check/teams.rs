//! Fusion par la casse, quasi-doublons, équipes sans match.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::json;
use unicode_normalization::UnicodeNormalization;

use super::{Finding, season_name};
use crate::legacy::{LegacySnapshot, Team};

pub struct CaseMerge {
    /// ancien `team.id` -> identifiant canonique.
    pub canon: BTreeMap<i64, i64>,
    /// identifiant canonique -> nom conservé.
    pub names: BTreeMap<i64, String>,
    pub groups: usize,
    pub absorbed: usize,
}

/// Saisons d'une équipe : saison d'un match (via la division) ou inscription.
fn seasons_of(s: &LegacySnapshot) -> BTreeMap<i64, BTreeSet<i64>> {
    let mut m: BTreeMap<i64, BTreeSet<i64>> = BTreeMap::new();
    for g in &s.games {
        if let Some(se) = s.season_of_division(g.division_id) {
            m.entry(g.team1_id).or_default().insert(se);
            m.entry(g.team2_id).or_default().insert(se);
        }
    }
    for r in &s.registrations {
        m.entry(r.team_id).or_default().insert(r.season_id);
    }
    m
}

pub fn merge_by_case(s: &LegacySnapshot) -> (CaseMerge, Vec<Finding>) {
    let seasons = seasons_of(s);
    let none = BTreeSet::new();
    let mut by_name: BTreeMap<String, Vec<&Team>> = BTreeMap::new();
    for t in &s.teams {
        by_name.entry(t.name.to_lowercase()).or_default().push(t);
    }
    let mut m = CaseMerge { canon: BTreeMap::new(), names: BTreeMap::new(), groups: 0, absorbed: 0 };
    let mut findings = vec![];
    for group in by_name.values() {
        let min = group.iter().map(|t| t.id).min().unwrap_or_default();
        let mut seen = BTreeSet::new();
        let mut common = BTreeSet::new();
        for t in group {
            for se in seasons.get(&t.id).unwrap_or(&none) {
                if !seen.insert(*se) {
                    common.insert(*se);
                }
            }
        }
        if group.len() == 1 || !common.is_empty() {
            for t in group {
                m.canon.insert(t.id, t.id);
                m.names.insert(t.id, t.name.clone());
            }
        }
        if group.len() == 1 {
            continue;
        }
        if !common.is_empty() {
            let teams: BTreeMap<String, &str> = group.iter().map(|t| (t.id.to_string(), t.name.as_str())).collect();
            findings.push(Finding {
                key: format!("team-case:{min}"),
                reasons: vec!["case_duplicate_same_season".into()],
                season: common.iter().map(|x| season_name(s, Some(*x))).collect::<Vec<_>>().join(" / "),
                team1: group[0].name.clone(),
                team2: group[1].name.clone(),
                details: format!("{} variantes de casse inscrites la même saison", group.len()),
                expected: json!({ "teams": teams, "common_seasons": common }),
                ..Default::default()
            });
            continue;
        }
        // Nom conservé : variante dont la saison la plus récente (start_date, puis id) est la plus récente.
        let latest = |t: &Team| {
            seasons
                .get(&t.id)
                .unwrap_or(&none)
                .iter()
                .filter_map(|id| s.seasons.iter().find(|x| x.id == *id))
                .map(|x| (x.start_date, x.id))
                .max()
        };
        let keep =
            group.iter().filter(|t| latest(t).is_some()).max_by_key(|t| latest(t)).or_else(|| group.iter().min_by_key(|t| t.id));
        m.names.insert(min, keep.map(|t| t.name.clone()).unwrap_or_default());
        group.iter().for_each(|t| {
            m.canon.insert(t.id, min);
        });
        m.groups += 1;
        m.absorbed += group.len() - 1;
    }
    (m, findings)
}

/// Minuscules, NFD, diacritiques et tout caractère hors `[a-z0-9]` supprimés.
fn normalized(name: &str) -> String {
    name.to_lowercase().nfd().filter(|c| c.is_ascii_alphanumeric()).collect()
}

fn levenshtein(a: &[char], b: &[char]) -> usize {
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            cur.push((prev[j] + usize::from(ca != cb)).min(prev[j + 1] + 1).min(cur[j] + 1));
        }
        prev = cur;
    }
    prev[b.len()]
}

fn near(a: &str, b: &str) -> bool {
    let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    let (ca, cb): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    a == b || (short.len() >= 4 && long.starts_with(short)) || levenshtein(&ca, &cb) <= 2
}

fn seasons_by_canon(s: &LegacySnapshot, m: &CaseMerge) -> BTreeMap<i64, BTreeSet<i64>> {
    let mut out: BTreeMap<i64, BTreeSet<i64>> = BTreeMap::new();
    for (team, set) in seasons_of(s) {
        if let Some(c) = m.canon.get(&team) {
            out.entry(*c).or_default().extend(set);
        }
    }
    out
}

pub fn near_duplicates(s: &LegacySnapshot, m: &CaseMerge) -> Vec<Finding> {
    let seasons = seasons_by_canon(s, m);
    let teams: Vec<(i64, &String, String)> = m.names.iter().map(|(id, n)| (*id, n, normalized(n))).collect();
    let mut out = vec![];
    for (i, (ia, na, fa)) in teams.iter().enumerate() {
        for (ib, nb, fb) in &teams[i + 1..] {
            // Variantes de casse restées séparées : déjà couvertes par `team-case`.
            if na.to_lowercase() == nb.to_lowercase() || !near(fa, fb) {
                continue;
            }
            let common: BTreeSet<i64> = match (seasons.get(ia), seasons.get(ib)) {
                (Some(a), Some(b)) => a.intersection(b).copied().collect(),
                _ => BTreeSet::new(),
            };
            out.push(Finding {
                key: format!("team-near:{ia}-{ib}"),
                reasons: vec!["near_duplicate".into()],
                season: common.iter().map(|x| season_name(s, Some(*x))).collect::<Vec<_>>().join(" / "),
                team1: na.to_string(),
                team2: nb.to_string(),
                details: if common.is_empty() {
                    "noms proches".into()
                } else {
                    "noms proches, même saison : seule keep_separate".into()
                },
                expected: json!({ "same_season": !common.is_empty(), "teams": { ia.to_string(): na, ib.to_string(): nb } }),
                ..Default::default()
            });
        }
    }
    out
}

pub fn without_match(s: &LegacySnapshot, m: &CaseMerge) -> Vec<Finding> {
    let played: BTreeSet<i64> =
        s.games.iter().flat_map(|g| [g.team1_id, g.team2_id]).filter_map(|t| m.canon.get(&t).copied()).collect();
    m.names
        .iter()
        .filter(|(id, _)| !played.contains(id))
        .map(|(id, name)| Finding {
            key: format!("team:{id}"),
            reasons: vec!["team_without_match".into()],
            team1: name.clone(),
            details: "équipe sans aucun match".into(),
            expected: json!({ "name": name }),
            ..Default::default()
        })
        .collect()
}
