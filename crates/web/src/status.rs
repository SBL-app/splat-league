//! Libellé et ton d'affichage des statuts (même couleur partout sur le site).
//!
//! Ce tableau prime sur `SeasonStatus::label()` (« Brouillon », « Inscriptions »…), qui n'est pas utilisé par le site.
//! « reporté » n'est pas un statut : les écrans l'affichent à part avec `status_badge(tone="warning")`.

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
    /// Suffixe de classe CSS (`badge-<ton>`) et nom du jeton `--color-<ton>`.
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
    pub pulse: bool,
}

const fn badge(label: &'static str, tone: Tone) -> Badge {
    Badge { label, tone, pulse: false }
}

pub fn match_status_badge(status: MatchStatus) -> Badge {
    match status {
        MatchStatus::Unscheduled => badge("à planifier", Tone::Neutral),
        MatchStatus::Scheduled => badge("planifié", Tone::Info),
        MatchStatus::InProgress => Badge { pulse: true, ..badge("en cours", Tone::Success) },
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
        SeasonStatus::Draft => badge("en préparation", Tone::Neutral),
        SeasonStatus::Registration => badge("inscriptions ouvertes", Tone::Info),
        SeasonStatus::Running => Badge { pulse: true, ..badge("en cours", Tone::Success) },
        SeasonStatus::Finished => badge("terminée", Tone::Neutral),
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
        assert_eq!((b.label, b.tone, b.pulse), ("en cours", Tone::Success, true));
        let b = match_status_badge(MatchStatus::Forfeit);
        assert_eq!((b.label, b.tone, b.pulse), ("forfait", Tone::Danger, false));
        let b = season_status_badge(SeasonStatus::Registration);
        assert_eq!((b.label, b.tone, b.pulse), ("inscriptions ouvertes", Tone::Info, false));
        assert!(season_status_badge(SeasonStatus::Running).pulse && !season_status_badge(SeasonStatus::Finished).pulse);
    }
}
