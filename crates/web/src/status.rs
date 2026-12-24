//! Libellé et ton d'affichage des statuts (même repère partout sur le site).
//!
//! Ce tableau prime sur `SeasonStatus::label()` (« Brouillon », « Inscriptions »…), qui n'est pas utilisé par le site.
//! « reporté » n'est pas un statut : les écrans l'affichent à part avec `status_badge(tone="warning")`.

use splat_db::LegacyClaimStatus;
use splat_db::models::{MatchStatus, RosterMoveKind, RosterMoveStatus, SeasonStatus};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Success,
    Warning,
    Danger,
    Info,
    Neutral,
}

impl Tone {
    /// Suffixe de classe CSS (`badge-<ton>`).
    pub fn as_str(self) -> &'static str {
        match self {
            Tone::Success => "success",
            Tone::Warning => "warning",
            Tone::Danger => "danger",
            Tone::Info => "info",
            Tone::Neutral => "neutral",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Badge {
    pub label: &'static str,
    pub tone: Tone,
}

const fn badge(label: &'static str, tone: Tone) -> Badge {
    Badge { label, tone }
}

pub fn match_status_badge(status: MatchStatus) -> Badge {
    match status {
        MatchStatus::Unscheduled => badge("à planifier", Tone::Neutral),
        MatchStatus::Scheduled => badge("planifié", Tone::Info),
        MatchStatus::InProgress => badge("en cours", Tone::Success),
        MatchStatus::AwaitingValidation => badge("en attente de validation", Tone::Warning),
        MatchStatus::Validated => badge("validé", Tone::Success),
        MatchStatus::Disputed => badge("contesté", Tone::Danger),
        MatchStatus::StaffDecision => badge("décision du staff", Tone::Warning),
        MatchStatus::Forfeit => badge("forfait", Tone::Danger),
        MatchStatus::NotPlayed => badge("non joué", Tone::Neutral),
    }
}

pub fn season_status_badge(status: SeasonStatus) -> Badge {
    match status {
        SeasonStatus::Draft => badge("En préparation", Tone::Neutral),
        SeasonStatus::Registration => badge("Inscriptions", Tone::Info),
        SeasonStatus::Running => badge("En cours", Tone::Success),
        SeasonStatus::Finished => badge("Terminée", Tone::Neutral),
    }
}

pub fn move_status_badge(status: RosterMoveStatus) -> Badge {
    match status {
        RosterMoveStatus::PendingPlayer => badge("en attente du joueur", Tone::Warning),
        RosterMoveStatus::PendingStaff => badge("en attente du staff", Tone::Warning),
        RosterMoveStatus::Approved => badge("validé", Tone::Success),
        RosterMoveStatus::Rejected => badge("refusé", Tone::Danger),
    }
}

pub fn claim_status_badge(status: LegacyClaimStatus) -> Badge {
    match status {
        LegacyClaimStatus::Pending => badge("en attente du staff", Tone::Warning),
        LegacyClaimStatus::Approved => badge("validé", Tone::Success),
        LegacyClaimStatus::Rejected => badge("refusé", Tone::Danger),
    }
}

pub fn move_kind_label(kind: RosterMoveKind) -> &'static str {
    match kind {
        RosterMoveKind::Add => "Ajout",
        RosterMoveKind::Transfer => "Transfert",
        RosterMoveKind::Leave => "Départ",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tableau_des_statuts() {
        let b = match_status_badge(MatchStatus::InProgress);
        assert_eq!((b.label, b.tone), ("en cours", Tone::Success));
        let b = match_status_badge(MatchStatus::Forfeit);
        assert_eq!((b.label, b.tone), ("forfait", Tone::Danger));
        let b = season_status_badge(SeasonStatus::Registration);
        assert_eq!((b.label, b.tone), ("Inscriptions", Tone::Info));
    }
}
