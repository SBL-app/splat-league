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

/// Une contestation : `match_result` au statut `contested` ou `game_result` au statut `disputed`.
#[derive(Debug, Clone)]
pub struct Contest {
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
    /// Une valeur par ligne de `team_stat` (`ties`, 0 si NULL).
    pub team_stat_ties: Vec<i64>,
    pub registrations: Vec<Registration>,
    pub members: Vec<TeamMember>,
    pub reports: Vec<Report>,
    /// Seulement les lignes contestées ; `rows_read` compte toutes les lignes des deux tables.
    pub contests: Vec<Contest>,
    pub proposals: Vec<Proposal>,
    /// Lignes lues par table (0 pour une table facultative absente).
    pub rows_read: BTreeMap<String, i64>,
    pub absent_tables: Vec<String>,
}

impl LegacySnapshot {
    pub fn season_of_division(&self, division_id: Option<i64>) -> Option<i64> {
        self.divisions.iter().find(|d| Some(d.id) == division_id)?.season_id
    }

    pub fn status_label(&self, g: &Game) -> Option<&str> {
        self.statuses.iter().find(|s| Some(s.id) == g.status_id)?.name.as_deref()
    }
}
