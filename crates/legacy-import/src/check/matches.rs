use serde_json::json;

use super::{CaseMerge, Finding, division_name, season_name};
use crate::legacy::status::{Category, category};
use crate::legacy::{Game, LegacySnapshot};

pub fn check(s: &LegacySnapshot, m: &CaseMerge) -> Vec<Finding> {
    s.games.iter().filter_map(|g| finding(s, m, g)).collect()
}

fn reasons(s: &LegacySnapshot, g: &Game) -> Vec<&'static str> {
    let mut r = vec![];
    let label = s.status_label(g);
    let cat = label.and_then(category);
    let scores = g.score1.zip(g.score2);
    let (lo, hi) = scores.map_or((0, 0), |(a, b)| (a.min(b), a.max(b)));

    // `is_forfeit` prime sur le libellé : pas de contrôle de statut pour un forfait.
    if !g.is_forfeit {
        if cat.is_none() {
            r.push("unknown_status");
        } else if cat != Some(Category::Concluded) {
            r.push("not_concluded");
        }
        if cat == Some(Category::Concluded) && scores.is_none() {
            r.push("score_missing");
        }
    }
    if scores.is_some_and(|(a, b)| a == b) {
        r.push("draw");
    }
    if !g.is_forfeit && cat == Some(Category::Concluded) && scores.is_some() && lo != hi && !(hi == 4 && (0..=3).contains(&lo)) {
        r.push("not_bo7");
    }
    if g.is_forfeit {
        match g.forfeit_team {
            // Forfaitaire = équipe 1 -> l'équipe 2 gagne 4-0, et inversement.
            Some(1) if scores != Some((0, 4)) => r.push("forfeit_not_4_0"),
            Some(2) if scores != Some((4, 0)) => r.push("forfeit_not_4_0"),
            Some(1 | 2) => {}
            _ => r.push("forfeit_side_unknown"),
        }
    }
    if g.week.is_none_or(|w| w < 1) {
        r.push("week_missing");
    }
    if s.season_of_division(g.division_id).is_none() {
        r.push("division_missing");
    }
    if g.team1_id == g.team2_id {
        r.push("same_team");
    }
    r
}

fn finding(s: &LegacySnapshot, m: &CaseMerge, g: &Game) -> Option<Finding> {
    let reasons = reasons(s, g);
    if reasons.is_empty() {
        return None;
    }
    let team = |id: i64| m.canon.get(&id).and_then(|c| m.names.get(c)).cloned().unwrap_or_else(|| "?".into());
    let n = |v: Option<i64>| v.map_or("?".to_string(), |v| v.to_string());
    let forfeit = match (g.is_forfeit, g.forfeit_team) {
        (false, _) => "non".to_string(),
        (true, Some(t)) => format!("oui (équipe {t} forfaitaire)"),
        (true, None) => "oui (équipe forfaitaire inconnue)".to_string(),
    };
    Some(Finding {
        key: format!("match:{}", g.id),
        reasons: reasons.iter().map(|r| r.to_string()).collect(),
        season: season_name(s, s.season_of_division(g.division_id)),
        division: division_name(s, g.division_id),
        team1: team(g.team1_id),
        team2: team(g.team2_id),
        score: format!("{}-{}", n(g.score1), n(g.score2)),
        status: s.status_label(g).unwrap_or("(NULL)").to_string(),
        forfeit,
        details: format!("semaine {}", n(g.week)),
        expected: json!({
            "week": g.week, "division_id": g.division_id, "team1_id": g.team1_id, "team2_id": g.team2_id,
            "score1": g.score1, "score2": g.score2, "status_id": g.status_id, "status": s.status_label(g),
            "is_forfeit": g.is_forfeit, "forfeit_team": g.forfeit_team,
        }),
    })
}
