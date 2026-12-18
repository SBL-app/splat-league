//! Divisions (rang) et saisons (premier lundi).

use std::collections::BTreeMap;

use serde_json::json;

use super::{Finding, season_name};
use crate::legacy::LegacySnapshot;

/// Premier entier écrit en chiffres arabes (surtout pas `division.level`, #45 §2).
pub fn rank(name: &str) -> Option<i64> {
    let start = name.find(|c: char| c.is_ascii_digit())?;
    name[start..].chars().take_while(char::is_ascii_digit).collect::<String>().parse().ok()
}

pub fn check(s: &LegacySnapshot) -> Vec<Finding> {
    let mut out = vec![];
    let mut per_season: BTreeMap<(i64, i64), usize> = BTreeMap::new();
    for d in &s.divisions {
        if let (Some(se), Some(r)) = (d.season_id, rank(&d.name)) {
            *per_season.entry((se, r)).or_default() += 1;
        }
    }
    for d in &s.divisions {
        let r = rank(&d.name);
        let why = match (r, d.season_id) {
            (None, _) => "aucun entier dans le nom",
            (Some(r), Some(se)) if per_season[&(se, r)] > 1 => "rang en double dans la saison",
            _ => continue,
        };
        out.push(Finding {
            key: format!("division:{}", d.id),
            reasons: vec!["division_rank".into()],
            season: season_name(s, d.season_id),
            division: d.name.clone(),
            details: why.into(),
            expected: json!({ "name": d.name, "season_id": d.season_id, "rank": r }),
            ..Default::default()
        });
    }
    for se in s.seasons.iter().filter(|x| x.start_date.is_none()) {
        out.push(Finding {
            key: format!("season:{}", se.id),
            reasons: vec!["season_start_missing".into()],
            season: se.name.clone(),
            details: "start_date NULL".into(),
            expected: json!({ "name": se.name, "start_date": null }),
            ..Default::default()
        });
    }
    out
}
