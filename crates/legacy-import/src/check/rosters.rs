//! Détection après fusions et exclusions : équipe dans deux divisions, rosters copiés par saison.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::json;

use super::{Finding, Normalized, division_name, season_name};
use crate::legacy::LegacySnapshot;

pub fn check(s: &LegacySnapshot, n: &Normalized) -> Vec<Finding> {
    let name = |t: i64| n.team_names.get(&t).cloned().unwrap_or_else(|| "?".into());
    // (équipe, saison) -> divisions où elle a joué : le roster est copié dans chaque saison jouée.
    let mut played: BTreeMap<(i64, i64), BTreeSet<i64>> = BTreeMap::new();
    for g in &n.games {
        if let (Some(se), Some(d)) = (s.season_of_division(g.division_id), g.division_id) {
            played.entry((g.team1, se)).or_default().insert(d);
            played.entry((g.team2, se)).or_default().insert(d);
        }
    }
    let mut out = vec![];
    let mut by_user: BTreeMap<(i64, i64), BTreeSet<i64>> = BTreeMap::new();
    for (&(team, se), divisions) in &played {
        if divisions.len() > 1 {
            out.push(Finding {
                key: format!("season-team:{team}:{se}"),
                reasons: vec!["team_two_divisions".into()],
                season: season_name(s, Some(se)),
                division: divisions.iter().map(|d| division_name(s, Some(*d))).collect::<Vec<_>>().join(" / "),
                team1: name(team),
                details: "matchs dans deux divisions de la même saison".into(),
                expected: json!({ "divisions": divisions }),
                ..Default::default()
            });
        }
        let roster: Vec<i64> = n.members.keys().filter(|(t, _)| *t == team).map(|(_, u)| *u).collect();
        if roster.len() > 8 {
            out.push(Finding {
                key: format!("roster-size:{team}:{se}"),
                reasons: vec!["roster_over_8".into()],
                season: season_name(s, Some(se)),
                team1: name(team),
                details: format!("roster copié de {} joueurs (informatif)", roster.len()),
                expected: json!({ "size": roster.len() }),
                ..Default::default()
            });
        }
        for u in roster {
            by_user.entry((u, se)).or_default().insert(team);
        }
    }
    for ((user, se), teams) in by_user.into_iter().filter(|(_, t)| t.len() > 1) {
        let pseudo = s.users.iter().find(|u| u.id == user).and_then(|u| u.discord_username.clone()).unwrap_or_default();
        let names: Vec<String> = teams.iter().map(|t| name(*t)).collect();
        out.push(Finding {
            key: format!("roster:{user}:{se}"),
            reasons: vec!["roster_conflict".into()],
            season: season_name(s, Some(se)),
            team1: names[0].clone(),
            team2: names[1].clone(),
            details: format!("pseudo Discord : {pseudo} ; équipes : {}", names.join(" / ")),
            expected: json!({ "teams": teams }),
            ..Default::default()
        });
    }
    out
}
