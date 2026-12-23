//! Éligibilité à la saison régulière après la pré-saison.

use jiff::Timestamp;

use crate::roster::{ROSTER_MIN, meets_roster_minimum};
use crate::time::{TimeError, build_season_weeks};

#[derive(Debug, Clone, Copy)]
pub struct EligibilityInput {
    /// Inscrite à la saison.
    pub registered: bool,
    pub roster_size: i64,
    /// Matchs de pré-saison réellement joués, repos et matchs non joués exclus par l'appelant.
    pub played_matches: i64,
    /// 0 = aucun minimum.
    pub min_matches: i64,
    /// Forçage d'éligibilité par l'admin : ne contourne que `NotEnoughMatches`.
    pub forced: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IneligibleReason {
    NotRegistered,
    RosterBelowMin,
    NotEnoughMatches,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EligibilityVerdict {
    Eligible {
        forced: bool,
    },
    /// `label` : libellé français affichable tel quel dans l'écran de placement.
    Ineligible {
        reason: IneligibleReason,
        label: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum EligibilityError {
    #[error("valeur négative")]
    Negative,
}

/// Minimum de matchs joués par défaut : ⌈semaines / 2⌉.
pub fn default_min_preseason_matches(weeks: usize) -> usize {
    weeks.div_ceil(2)
}

/// Fermeture des inscriptions : lundi 00:00 (fuseau `tz`) de la semaine N − max(M, 1) + 1. Une équipe inscrite pendant une
/// semaine joue à partir de la suivante : il lui en reste alors assez pour atteindre le minimum M.
pub fn registration_closes_at(first_monday: &str, weeks: i32, min_matches: i64, tz: &str) -> Result<Timestamp, TimeError> {
    let bounds = build_season_weeks(first_monday, weeks, 0, tz)?;
    // `min_matches` ≤ `weeks` (CHECK en base).
    let index = bounds.len().saturating_sub(min_matches.max(1) as usize);
    Ok(bounds[index].starts_at)
}

/// Ordre d'évaluation : `NotRegistered` → `RosterBelowMin` → `NotEnoughMatches`.
pub fn check_preseason_eligibility(input: &EligibilityInput) -> Result<EligibilityVerdict, EligibilityError> {
    let EligibilityInput { registered, roster_size, played_matches: p, min_matches: m, forced } = *input;
    if roster_size < 0 || p < 0 || m < 0 {
        return Err(EligibilityError::Negative);
    }
    let no = |reason, label: String| Ok(EligibilityVerdict::Ineligible { reason, label });
    if !registered {
        return no(IneligibleReason::NotRegistered, "Non inscrite à la saison".into());
    }
    if !meets_roster_minimum(roster_size) {
        return no(IneligibleReason::RosterBelowMin, format!("Roster de {roster_size} joueur(s), {ROSTER_MIN} minimum"));
    }
    if p >= m {
        return Ok(EligibilityVerdict::Eligible { forced: false });
    }
    if forced {
        return Ok(EligibilityVerdict::Eligible { forced: true });
    }
    let (noun, part) = if p >= 2 { ("matchs", "joués") } else { ("match", "joué") };
    no(IneligibleReason::NotEnoughMatches, format!("{p} {noun} {part} sur {m} requis"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use IneligibleReason::*;

    fn input() -> EligibilityInput {
        EligibilityInput { registered: true, roster_size: 5, played_matches: 3, min_matches: 3, forced: false }
    }
    fn no(reason: IneligibleReason, label: &str) -> EligibilityVerdict {
        EligibilityVerdict::Ineligible { reason, label: label.into() }
    }
    fn check(i: EligibilityInput) -> EligibilityVerdict {
        check_preseason_eligibility(&i).unwrap()
    }

    #[test]
    fn eligible() {
        assert_eq!(check(input()), EligibilityVerdict::Eligible { forced: false });
        // Forçage inutile : le minimum est atteint sans lui.
        assert_eq!(check(EligibilityInput { forced: true, ..input() }), EligibilityVerdict::Eligible { forced: false });
    }

    #[test]
    fn matchs_insuffisants() {
        let one = EligibilityInput { played_matches: 1, ..input() };
        assert_eq!(check(one), no(NotEnoughMatches, "1 match joué sur 3 requis"));
        assert_eq!(check(EligibilityInput { played_matches: 2, ..input() }), no(NotEnoughMatches, "2 matchs joués sur 3 requis"));
        assert_eq!(check(EligibilityInput { forced: true, ..one }), EligibilityVerdict::Eligible { forced: true });
    }

    #[test]
    fn roster_et_inscription() {
        let small = EligibilityInput { roster_size: 3, forced: true, ..input() };
        assert_eq!(check(small), no(RosterBelowMin, "Roster de 3 joueur(s), 4 minimum"));
        let out = EligibilityInput { registered: false, roster_size: 0, forced: true, ..input() };
        assert_eq!(check(out), no(NotRegistered, "Non inscrite à la saison"));
    }

    #[test]
    fn sans_minimum() {
        assert_eq!(
            check(EligibilityInput { played_matches: 0, min_matches: 0, ..input() }),
            EligibilityVerdict::Eligible { forced: false }
        );
    }

    #[test]
    fn minimum_par_defaut() {
        assert_eq!([3, 4, 5].map(default_min_preseason_matches), [2, 2, 3]);
    }

    #[test]
    fn fermeture_des_inscriptions() {
        let closes = |weeks, min| registration_closes_at("2027-01-04", weeks, min, "Europe/Paris").unwrap().to_string();
        // Lundis 00:00 à Paris : semaine 1 = 4 janvier, 2 = 11, 3 = 18, 4 = 25.
        assert_eq!(closes(3, 2), "2027-01-10T23:00:00Z");
        assert_eq!(closes(4, 2), "2027-01-17T23:00:00Z");
        assert_eq!(closes(4, 3), "2027-01-10T23:00:00Z");
        assert_eq!(closes(4, 0), "2027-01-24T23:00:00Z", "M = 0 : comme 1");
        assert_eq!(closes(4, 1), closes(4, 0));
        assert_eq!(closes(4, 4), "2027-01-03T23:00:00Z", "M = N : avant la semaine 1");
        // Heure d'été le 28 mars, heure d'hiver le 31 octobre : toujours minuit à Paris.
        let summer = registration_closes_at("2027-03-15", 4, 2, "Europe/Paris").unwrap();
        assert_eq!(summer.to_string(), "2027-03-28T22:00:00Z");
        let winter = registration_closes_at("2027-10-18", 4, 2, "Europe/Paris").unwrap();
        assert_eq!(winter.to_string(), "2027-10-31T23:00:00Z");
    }

    #[test]
    fn negatif() {
        for i in [
            EligibilityInput { roster_size: -1, ..input() },
            EligibilityInput { played_matches: -1, ..input() },
            EligibilityInput { min_matches: -1, ..input() },
        ] {
            assert_eq!(check_preseason_eligibility(&i), Err(EligibilityError::Negative));
        }
    }
}
