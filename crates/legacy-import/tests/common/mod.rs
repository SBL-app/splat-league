//! Instantanés construits à la main (données synthétiques).
#![allow(dead_code)]

use splat_legacy_import::legacy::*;

pub fn snap() -> LegacySnapshot {
    let season = |id, name: &str, d: &str| Season { id, name: name.into(), start_date: Some(d.parse().unwrap()) };
    let div = |id, name: &str, season_id| Division { id, name: name.into(), season_id };
    let status = |id, name: &str| GameStatus { id, name: Some(name.into()) };
    LegacySnapshot {
        seasons: vec![season(1, "S1", "2024-01-01"), season(2, "S2", "2024-06-03")],
        divisions: vec![
            div(1, "Division 1", Some(1)),
            div(2, "Division 1", Some(2)),
            div(3, "Division 2", Some(1)),
            div(9, "Division 9", None),
        ],
        statuses: vec![status(1, "joué"), status(2, "à jouer")],
        ..Default::default()
    }
}

pub fn team(id: i64, name: &str) -> Team {
    Team { id, name: name.into(), captain_user_id: None }
}

/// Match conforme par défaut : semaine 1, division 1 (saison 1), statut « joué ».
pub fn game(id: i64, t1: i64, t2: i64, score: Option<(i64, i64)>) -> Game {
    Game {
        id,
        week: Some(1),
        team1_id: t1,
        team2_id: t2,
        score1: score.map(|s| s.0),
        score2: score.map(|s| s.1),
        winner: None,
        status_id: Some(1),
        division_id: Some(1),
        is_forfeit: false,
        forfeit_team: None,
        date: None,
    }
}

pub fn user(id: i64, discord: bool) -> User {
    User { id, discord_id: discord.then(|| format!("d{id}")), discord_username: Some(format!("pseudo{id}")), username: None }
}

pub fn member(team_id: i64, user_id: i64, role: &str, joined: &str) -> TeamMember {
    TeamMember { team_id, user_id, role: role.into(), joined_at: Some(joined.into()) }
}
