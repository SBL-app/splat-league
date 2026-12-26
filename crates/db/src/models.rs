//! Lignes et énumérations PostgreSQL.

use splat_core::playoffs::{PlayoffConfig, PlayoffFormat};
use uuid::Uuid;

use crate::{SqlDate, Ts};

macro_rules! pg_enum {
    ($name:ident, $pg:literal, [$($variant:ident),*]) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, sqlx::Type, serde::Serialize, serde::Deserialize)]
        #[sqlx(type_name = $pg, rename_all = "snake_case")]
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($variant),* }
    };
}

pg_enum!(SeasonStatus, "season_status", [Draft, Registration, Running, Finished]);
// Un tournoi (#266) est une saison sans phase régulière.
pg_enum!(SeasonKind, "season_kind", [Season, Tournament]);
pg_enum!(RosterMoveKind, "roster_move_kind", [Add, Transfer, Leave]);
pg_enum!(RosterMoveStatus, "roster_move_status", [PendingPlayer, PendingStaff, Approved, Rejected]);
pg_enum!(WeekKind, "week_kind", [Regular, Catchup, Tiebreak, Playoff, Preseason]);
pg_enum!(MapMode, "map_mode", [Imposed, Pickban]);
pg_enum!(MatchKind, "match_kind", [Regular, Tiebreak, Playoff, Preseason]);
pg_enum!(
    MatchStatus,
    "match_status",
    [Unscheduled, Scheduled, InProgress, AwaitingValidation, Validated, Disputed, StaffDecision, Forfeit, NotPlayed]
);
pg_enum!(DivisionKind, "division_kind", [Division, Preseason]);
// Pré-saison par seeding (#222) : origine et intention d'un match, défi de match libre.
pg_enum!(MatchOrigin, "match_origin", [Proposed, Free]);
pg_enum!(MatchIntent, "match_intent", [ConfirmLevel, TestLimit]);
pg_enum!(ChallengeStatus, "challenge_status", [Pending, Accepted, Declined, Cancelled]);
pg_enum!(SlotStatus, "slot_status", [Open, Accepted, Withdrawn]);
pg_enum!(PostponementStatus, "postponement_status", [PendingTeam, PendingStaff, Approved, Rejected]);
pg_enum!(PickbanKind, "pickban_kind", [Ban, Pick]);
pg_enum!(DisputeStatus, "dispute_status", [Open, Resolved]);
pg_enum!(LegacyClaimStatus, "legacy_claim_status", [Pending, Approved, Rejected]);

impl SeasonStatus {
    pub fn label(self) -> &'static str {
        match self {
            SeasonStatus::Draft => "Brouillon",
            SeasonStatus::Registration => "Inscriptions",
            SeasonStatus::Running => "En cours",
            SeasonStatus::Finished => "Terminée",
        }
    }
}

impl MatchKind {
    pub fn to_core(self) -> splat_core::standings::MatchKind {
        match self {
            MatchKind::Regular => splat_core::standings::MatchKind::Regular,
            MatchKind::Tiebreak => splat_core::standings::MatchKind::Tiebreak,
            MatchKind::Playoff => splat_core::standings::MatchKind::Playoff,
            MatchKind::Preseason => splat_core::standings::MatchKind::Preseason,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Organization {
    pub id: Uuid,
    pub discord_guild_id: String,
    pub name: String,
    pub timezone: String,
    pub pickban_timeout_sec: i32,
    pub admin_role_id: Option<String>,
    pub staff_role_id: Option<String>,
    pub staff_channel_id: Option<String>,
    pub import_required: bool,
    pub created_at: Ts,
}

#[derive(Debug, Clone)]
pub struct League {
    pub id: Uuid,
    pub organization_id: Uuid,
    pub name: String,
    pub created_at: Ts,
}

#[derive(Debug, Clone)]
pub struct Season {
    pub id: Uuid,
    pub organization_id: Uuid,
    pub league_id: Uuid,
    pub name: String,
    pub kind: SeasonKind,
    pub status: SeasonStatus,
    /// Tournoi : jour de `starts_at`.
    pub first_monday: SqlDate,
    /// Tournoi seulement : jour et heure de début.
    pub starts_at: Option<Ts>,
    /// Tournoi seulement : `PickbanFrom::code`.
    pub pickban_from: Option<String>,
    pub catchup_weeks: i32,
    pub created_at: Ts,
}

impl Season {
    /// Refuse ce qui n'existe que dans une saison : divisions, calendrier, pré-saison.
    pub(crate) fn ensure_not_tournament(&self) -> crate::Result<()> {
        if self.kind == SeasonKind::Tournament { Err(crate::Error::NotForTournament) } else { Ok(()) }
    }

    /// `AAAA-MM-JJ`.
    pub fn first_monday_str(&self) -> String {
        self.first_monday.to_jiff().to_string()
    }
}

#[derive(Debug, Clone)]
pub struct Division {
    pub id: Uuid,
    pub organization_id: Uuid,
    pub season_id: Uuid,
    pub rank: i32,
    pub name: String,
    pub discord_category_id: Option<String>,
    pub results_channel_id: Option<String>,
    pub weekly_channel_id: Option<String>,
    pub chat_channel_id: Option<String>,
    /// Top N qualifié en playoffs ; `None` = playoffs désactivés.
    pub playoff_teams: Option<i32>,
    /// `PlayoffFormat::code`.
    pub playoff_format: String,
    pub created_at: Ts,
}

impl Division {
    /// Réglages des playoffs ; `None` = désactivés.
    pub fn playoffs(&self) -> Option<PlayoffConfig> {
        Some(PlayoffConfig { teams: self.playoff_teams? as usize, format: PlayoffFormat::parse(&self.playoff_format)? })
    }
}

#[derive(Debug, Clone)]
pub struct Week {
    pub id: Uuid,
    pub organization_id: Uuid,
    pub division_id: Uuid,
    pub index: i32,
    pub starts_at: Ts,
    pub ends_at: Ts,
    pub kind: WeekKind,
    pub map_mode: MapMode,
    pub game0_mode: Option<String>,
    pub game0_stage: Option<String>,
    pub bans_per_turn: i32,
}

#[derive(Debug, Clone)]
pub struct Match {
    pub id: Uuid,
    pub organization_id: Uuid,
    pub division_id: Uuid,
    pub week_id: Uuid,
    pub team_a_id: Uuid,
    pub team_b_id: Uuid,
    pub kind: MatchKind,
    pub status: MatchStatus,
    pub scheduled_at: Option<Ts>,
    pub forfeit_loser: Option<String>,
    pub playoff_round: Option<i32>,
    pub playoff_position: Option<i32>,
    /// Score repris de l'ancienne plateforme, sans manches (#46). Jamais écrit par l'application.
    pub historical_score_a: Option<i32>,
    pub historical_score_b: Option<i32>,
}

impl Match {
    /// Validé ou forfait.
    pub fn is_concluded(&self) -> bool {
        matches!(self.status, MatchStatus::Validated | MatchStatus::Forfeit)
    }
}

/// Utilisateur réduit à ce qu'affichent le site et le bot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserRef {
    pub user_id: Uuid,
    pub discord_id: String,
    pub discord_username: String,
}
