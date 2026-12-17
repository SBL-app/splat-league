//! Modes et cartes de Splatoon 3 : liste statique (SPEC §9).

use serde::{Deserialize, Serialize};

/// Mode de jeu ; sérialisé avec son code court (`"TW"`, `"SZ"`…), comme en base.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Mode {
    TW,
    SZ,
    TC,
    RM,
    CB,
}

impl Mode {
    pub const ALL: [Mode; 5] = [Mode::TW, Mode::SZ, Mode::TC, Mode::RM, Mode::CB];

    pub fn code(self) -> &'static str {
        match self {
            Mode::TW => "TW",
            Mode::SZ => "SZ",
            Mode::TC => "TC",
            Mode::RM => "RM",
            Mode::CB => "CB",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Mode::TW => "Guerre de territoire",
            Mode::SZ => "Défense de zone",
            Mode::TC => "Mission bazookarpe",
            Mode::RM => "Expédition risquée",
            Mode::CB => "Pluie de palourdes",
        }
    }

    pub fn parse(code: &str) -> Option<Mode> {
        Mode::ALL.into_iter().find(|m| m.code() == code)
    }
}

impl std::fmt::Display for Mode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}

/// Identifiant de carte (slug kebab-case de [`STAGES`]).
pub type StageId = String;

pub struct Stage {
    pub id: &'static str,
    pub name: &'static str,
}

/// Cartes multijoueur de Splatoon 3 (25), hors Salmon Run et Grand Splatlands Bowl (Tricolor Turf War uniquement).
pub const STAGES: &[Stage] = &[
    Stage { id: "urchin-underpass", name: "Passage Turbot" },
    Stage { id: "hammerhead-bridge", name: "Pont Esturgeon" },
    Stage { id: "scorch-gorge", name: "Canyon aux colonnes" },
    Stage { id: "eeltail-alley", name: "Banlieue Balibot" },
    Stage { id: "undertow-spillway", name: "Réservoir Rigadelle" },
    Stage { id: "mincemeat-metalworks", name: "Casse Rascasse" },
    Stage { id: "hagglefish-market", name: "Marché Grefin" },
    Stage { id: "sturgeon-shipyard", name: "Chantier Narval" },
    Stage { id: "mahi-mahi-resort", name: "Club Ca$halot" },
    Stage { id: "inkblot-art-academy", name: "Institut Calam'arts" },
    Stage { id: "museum-d-alfonsino", name: "Galeries Guppy" },
    Stage { id: "flounder-heights", name: "Lotissement Filament" },
    Stage { id: "brinewater-springs", name: "Sources Sauret" },
    Stage { id: "manta-maria", name: "Manta Maria" },
    Stage { id: "humpback-pump-track", name: "Piste Méroule" },
    Stage { id: "barnacle-and-dime", name: "Halles de Port-merlu" },
    Stage { id: "crableg-capital", name: "Quartier Crabe-ciels" },
    Stage { id: "shipshape-cargo-co", name: "Chaland Flétan" },
    Stage { id: "robo-rom-en", name: "Arène Méca-ramen" },
    Stage { id: "bluefin-depot", name: "Mine Marine" },
    Stage { id: "marlin-airport", name: "Terminal Rorqual" },
    Stage { id: "lemuria-hub", name: "Gare Aiguillat" },
    Stage { id: "wahoo-world", name: "Parc Carapince" },
    Stage { id: "umami-ruins", name: "Ruines Uma'mi" },
    Stage { id: "makomart", name: "Supermarché Cétacé" },
];

pub fn is_stage_id(id: &str) -> bool {
    STAGES.iter().any(|s| s.id == id)
}

pub fn stage_name(id: &str) -> Option<&'static str> {
    STAGES.iter().find(|s| s.id == id).map(|s| s.name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn modes() {
        let codes: Vec<_> = Mode::ALL.iter().map(|m| m.code()).collect();
        assert_eq!(codes, ["TW", "SZ", "TC", "RM", "CB"]);
        assert_eq!(Mode::parse("RM"), Some(Mode::RM));
        assert_eq!(Mode::parse("XX"), None);
    }

    #[test]
    fn stages_uniques_kebab_case() {
        let ids: HashSet<_> = STAGES.iter().map(|s| s.id).collect();
        assert_eq!(ids.len(), STAGES.len());
        for s in STAGES {
            assert!(
                s.id.split('-').all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())),
                "{}",
                s.id
            );
            assert!(!s.name.is_empty());
        }
        assert!(is_stage_id("scorch-gorge"));
        assert!(!is_stage_id("nope"));
    }
}
