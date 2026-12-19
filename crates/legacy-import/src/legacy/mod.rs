//! Instantané typé de l'ancienne base (schéma Doctrine de la branche `main` du dépôt `api`).

use std::collections::BTreeMap;

use jiff::civil::{Date, DateTime};

pub mod read;
pub mod status;

#[derive(Debug, Clone)]
pub struct Season {
    pub id: i64,
    pub name: String,
    pub start_date: Option<Date>,
}

#[derive(Debug, Clone)]
pub struct Division {
    pub id: i64,
    pub name: String,
    pub season_id: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct Team {
    pub id: i64,
    pub name: String,
    pub captain_user_id: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct GameStatus {
    pub id: i64,
    pub name: Option<String>,
}

/// Un match (table `game`).
#[derive(Debug, Clone)]
pub struct Game {
    pub id: i64,
    pub week: Option<i64>,
    pub team1_id: i64,
    pub team2_id: i64,
    pub score1: Option<i64>,
    pub score2: Option<i64>,
    pub winner: Option<i64>,
    pub status_id: Option<i64>,
    pub division_id: Option<i64>,
    pub is_forfeit: bool,
    /// 1 ou 2 : l'équipe **forfaitaire**.
    pub forfeit_team: Option<i64>,
    /// Heure locale sans fuseau (Doctrine), souvent NULL.
    pub date: Option<DateTime>,
}

/// Une ligne `team_stat` (statistiques tenues par l'ancienne production) ; NULL lu comme 0.
#[derive(Debug, Clone, Default)]
pub struct TeamStat {
    pub id: i64,
    pub team_id: Option<i64>,
    pub division_id: Option<i64>,
    pub points: i64,
    pub wins: i64,
    pub losses: i64,
    pub ties: i64,
    pub win_rounds: i64,
    pub loose_rounds: i64,
}

#[derive(Debug, Clone)]
pub struct User {
    pub id: i64,
    pub discord_id: Option<String>,
    pub discord_username: Option<String>,
    pub username: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Registration {
    pub season_id: i64,
    pub team_id: i64,
    pub created_at: Option<DateTime>,
}

#[derive(Debug, Clone)]
pub struct TeamMember {
    pub team_id: i64,
    pub user_id: i64,
    pub role: String,
    /// Horodatage ISO (comparable comme texte).
    pub joined_at: Option<String>,
}

/// Un report (`match_report`) : motif et demandeur non repris.
#[derive(Debug, Clone)]
pub struct Report {
    pub game_id: i64,
    pub team_id: i64,
    pub created_at: Option<DateTime>,
}

/// Une soumission de score (`match_result` ou `game_result`), toutes les lignes ; seules les contestations sont reprises.
#[derive(Debug, Clone)]
pub struct ScoreSubmission {
    pub table: &'static str,
    pub status: String,
    pub game_id: i64,
    pub submitted_by_id: Option<i64>,
    /// `contest_reason` (`match_result` seulement).
    pub reason: Option<String>,
    pub created_at: Option<DateTime>,
}

/// Une proposition de créneau (`match_proposal`).
#[derive(Debug, Clone)]
pub struct Proposal {
    pub game_id: i64,
    pub proposer_id: Option<i64>,
    pub proposed_date: Option<DateTime>,
    pub status: String,
    pub created_at: Option<DateTime>,
}

#[derive(Debug, Clone, Default)]
pub struct LegacySnapshot {
    pub seasons: Vec<Season>,
    pub divisions: Vec<Division>,
    pub teams: Vec<Team>,
    pub statuses: Vec<GameStatus>,
    pub games: Vec<Game>,
    pub users: Vec<User>,
    pub team_stats: Vec<TeamStat>,
    pub registrations: Vec<Registration>,
    pub members: Vec<TeamMember>,
    pub reports: Vec<Report>,
    pub results: Vec<ScoreSubmission>,
    pub proposals: Vec<Proposal>,
    /// Lignes lues par table (0 pour une table facultative absente).
    pub rows_read: BTreeMap<String, i64>,
    pub absent_tables: Vec<String>,
}

/// Statuts connus (entités Doctrine de `main`) ; un autre statut refuse l'import (#52).
pub const RESULT_STATUSES: [(&str, &str); 6] = [
    ("match_result", "pending"),
    ("match_result", "validated"),
    ("match_result", "contested"),
    ("game_result", "pending_validation"),
    ("game_result", "confirmed"),
    ("game_result", "disputed"),
];
pub const PROPOSAL_STATUSES: [&str; 4] = ["pending", "accepted", "rejected", "counter"];

impl Game {
    /// `winner` renseigné qui contredit le score (#45 §3c).
    pub fn winner_mismatch(&self) -> bool {
        let derived = self.score1.zip(self.score2).and_then(|(a, b)| (a != b).then_some(if a > b { 1 } else { 2 }));
        self.winner.is_some_and(|w| derived != Some(w))
    }
}

impl ScoreSubmission {
    /// `match_result` contesté ou `game_result` disputé.
    pub fn is_contest(&self) -> bool {
        matches!((self.table, self.status.as_str()), ("match_result", "contested") | ("game_result", "disputed"))
    }
}

impl LegacySnapshot {
    pub fn season_of_division(&self, division_id: Option<i64>) -> Option<i64> {
        self.divisions.iter().find(|d| Some(d.id) == division_id)?.season_id
    }

    pub fn status_label(&self, g: &Game) -> Option<&str> {
        self.statuses.iter().find(|s| Some(s.id) == g.status_id)?.name.as_deref()
    }
}
