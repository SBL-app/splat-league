//! Rosters et mouvements de joueurs (SPEC §5).

pub const ROSTER_MAX: i64 = 8;
pub const ROSTER_MIN: i64 = 4;
pub const ADD_QUOTA: i64 = 2;
pub const TRANSFER_QUOTA: i64 = 2;

#[derive(Debug, Clone)]
pub struct SeasonTeamCtx<Id> {
    pub season_team_id: Id,
    pub division_rank: i32,
    pub roster_size: i64,
    pub adds_used: i64,
    pub transfers_in_used: i64,
}

/// - `Building` : inscriptions ouvertes, ni minimum ni quotas.
/// - `Locked` : inscriptions closes ou pré-saison, minimum appliqué, pas de quotas.
/// - `InSeason` : dès la semaine 1 de la saison régulière, minimum et quotas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RosterPhase {
    Building,
    Locked,
    InSeason,
}

#[derive(Debug, Clone)]
pub enum PlayerSeasonCtx<Id> {
    None,
    Active { season_team_id: Id, division_rank: i32, roster_size: i64 },
    Left { last_season_team_id: Id, division_rank: i32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveKind {
    Add,
    Transfer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum MoveError {
    #[error("le roster passerait sous le minimum de {} joueurs", ROSTER_MIN)]
    RosterMin,
    #[error("roster complet")]
    RosterFull,
    #[error("quota d'ajouts atteint")]
    AddQuota,
    #[error("quota de transferts atteint")]
    TransferQuota,
    /// `from` : rang de la division d'origine du joueur.
    #[error("un joueur de D{from} ne peut rejoindre qu'une division ≤ D{}", .from + 1)]
    DivisionRule { from: i32 },
    #[error("déjà dans cette équipe")]
    SameTeam,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JoinClass {
    pub kind: MoveKind,
    pub consumes_quota: bool,
}

/// Transfert de la division n vers m autorisé ssi m ≤ n + 1 (rang 1 = plus haute).
pub fn can_transfer_division(from_rank: i32, to_rank: i32) -> bool {
    to_rank <= from_rank + 1
}

/// Une équipe est plaçable (division, pré-saison) ssi elle respecte le roster minimum.
pub fn meets_roster_minimum(roster_size: i64) -> bool {
    roster_size >= ROSTER_MIN
}

fn departure_breaks_minimum(roster_size: i64, phase: RosterPhase) -> bool {
    phase != RosterPhase::Building && !meets_roster_minimum(roster_size - 1)
}

/// `off_quota` : ajout hors quota accordé par le staff, ignore et ne consomme pas les quotas.
pub fn classify_join<Id: PartialEq>(
    player: &PlayerSeasonCtx<Id>,
    target: &SeasonTeamCtx<Id>,
    phase: RosterPhase,
    off_quota: bool,
) -> Result<JoinClass, MoveError> {
    if let PlayerSeasonCtx::Active { season_team_id, roster_size, .. } = player {
        if *season_team_id == target.season_team_id {
            return Err(MoveError::SameTeam);
        }
        if departure_breaks_minimum(*roster_size, phase) {
            return Err(MoveError::RosterMin);
        }
    }
    if target.roster_size >= ROSTER_MAX {
        return Err(MoveError::RosterFull);
    }
    let (kind, from_rank) = match player {
        PlayerSeasonCtx::None => (MoveKind::Add, None),
        PlayerSeasonCtx::Active { division_rank, .. } | PlayerSeasonCtx::Left { division_rank, .. } => {
            (MoveKind::Transfer, Some(*division_rank))
        }
    };
    let in_season = phase == RosterPhase::InSeason;
    if in_season {
        if let Some(from) = from_rank.filter(|&r| !can_transfer_division(r, target.division_rank)) {
            return Err(MoveError::DivisionRule { from });
        }
        if off_quota {
            return Ok(JoinClass { kind, consumes_quota: false });
        }
        if kind == MoveKind::Transfer && target.transfers_in_used >= TRANSFER_QUOTA {
            return Err(MoveError::TransferQuota);
        }
        if kind == MoveKind::Add && target.adds_used >= ADD_QUOTA {
            return Err(MoveError::AddQuota);
        }
    }
    Ok(JoinClass { kind, consumes_quota: in_season })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeaveBy {
    Member,
    Staff,
}

/// Départ d'un joueur. Le staff peut forcer un départ sous le minimum ; renvoie `true` (sous le minimum) dans ce cas.
pub fn classify_leave(roster_size: i64, phase: RosterPhase, by: LeaveBy) -> Result<bool, MoveError> {
    let below = departure_breaks_minimum(roster_size, phase);
    if below && by != LeaveBy::Staff {
        return Err(MoveError::RosterMin);
    }
    Ok(below)
}

#[cfg(test)]
mod tests {
    use super::*;
    use RosterPhase::*;

    fn team() -> SeasonTeamCtx<&'static str> {
        SeasonTeamCtx { season_team_id: "t", division_rank: 2, roster_size: 5, adds_used: 0, transfers_in_used: 0 }
    }
    fn active(id: &'static str, rank: i32, size: i64) -> PlayerSeasonCtx<&'static str> {
        PlayerSeasonCtx::Active { season_team_id: id, division_rank: rank, roster_size: size }
    }
    fn left(rank: i32) -> PlayerSeasonCtx<&'static str> {
        PlayerSeasonCtx::Left { last_season_team_id: "a", division_rank: rank }
    }
    const ADD: JoinClass = JoinClass { kind: MoveKind::Add, consumes_quota: true };
    const TRANSFER: JoinClass = JoinClass { kind: MoveKind::Transfer, consumes_quota: true };
    const FREE_TRANSFER: JoinClass = JoinClass { kind: MoveKind::Transfer, consumes_quota: false };

    #[test]
    fn regle_de_division() {
        assert!(can_transfer_division(1, 2));
        assert!(!can_transfer_division(1, 3));
        assert!(can_transfer_division(7, 1));
        assert!(can_transfer_division(3, 3));
    }

    #[test]
    fn roster_plein() {
        for phase in [Building, Locked, InSeason] {
            let full = SeasonTeamCtx { roster_size: 8, ..team() };
            assert_eq!(classify_join(&PlayerSeasonCtx::None, &full, phase, false), Err(MoveError::RosterFull));
        }
    }

    #[test]
    fn quotas() {
        let none = PlayerSeasonCtx::None;
        assert_eq!(classify_join(&none, &SeasonTeamCtx { adds_used: 1, ..team() }, InSeason, false), Ok(ADD));
        assert_eq!(classify_join(&none, &SeasonTeamCtx { adds_used: 2, ..team() }, InSeason, false), Err(MoveError::AddQuota));
        let p = active("a", 2, 5);
        assert!(classify_join(&p, &SeasonTeamCtx { transfers_in_used: 1, ..team() }, InSeason, false).is_ok());
        assert_eq!(
            classify_join(&p, &SeasonTeamCtx { transfers_in_used: 2, ..team() }, InSeason, false),
            Err(MoveError::TransferQuota)
        );
    }

    #[test]
    fn joueur_parti() {
        assert_eq!(
            classify_join(&left(1), &SeasonTeamCtx { division_rank: 3, ..team() }, InSeason, false),
            Err(MoveError::DivisionRule { from: 1 })
        );
        assert_eq!(classify_join(&left(1), &SeasonTeamCtx { division_rank: 2, ..team() }, InSeason, false), Ok(TRANSFER));
    }

    #[test]
    fn meme_equipe() {
        let p = active("t", 2, 5);
        assert_eq!(classify_join(&p, &team(), InSeason, false), Err(MoveError::SameTeam));
        assert_eq!(classify_join(&p, &team(), Building, false), Err(MoveError::SameTeam));
    }

    #[test]
    fn avant_saison_sans_quota_ni_division() {
        let p = active("a", 1, 5);
        for phase in [Building, Locked] {
            let t = SeasonTeamCtx { division_rank: 5, transfers_in_used: 9, ..team() };
            assert_eq!(classify_join(&p, &t, phase, false), Ok(FREE_TRANSFER));
        }
    }

    #[test]
    fn minimum_prioritaire() {
        let p = active("a", 1, 4);
        let worst = SeasonTeamCtx { roster_size: 8, division_rank: 5, transfers_in_used: 2, ..team() };
        for phase in [Locked, InSeason] {
            assert_eq!(classify_join(&p, &team(), phase, false), Err(MoveError::RosterMin));
            assert_eq!(classify_join(&p, &worst, phase, false), Err(MoveError::RosterMin));
        }
        assert_eq!(classify_join(&p, &team(), Building, false), Ok(FREE_TRANSFER));
        assert_eq!(classify_join(&active("a", 2, 5), &team(), InSeason, false), Ok(TRANSFER));
    }

    #[test]
    fn departs() {
        for phase in [Locked, InSeason] {
            assert_eq!(classify_leave(4, phase, LeaveBy::Member), Err(MoveError::RosterMin));
        }
        assert_eq!(classify_leave(4, Building, LeaveBy::Member), Ok(false));
        assert_eq!(classify_leave(5, InSeason, LeaveBy::Member), Ok(false));
        assert_eq!(classify_leave(4, InSeason, LeaveBy::Staff), Ok(true));
    }

    #[test]
    fn hors_quota() {
        let exhausted = SeasonTeamCtx { adds_used: 2, transfers_in_used: 2, ..team() };
        assert_eq!(
            classify_join(&PlayerSeasonCtx::None, &exhausted, InSeason, true),
            Ok(JoinClass { kind: MoveKind::Add, consumes_quota: false })
        );
        assert_eq!(classify_join(&left(2), &exhausted, InSeason, true), Ok(FREE_TRANSFER));
        let full = SeasonTeamCtx { roster_size: 8, ..team() };
        assert_eq!(classify_join(&PlayerSeasonCtx::None, &full, InSeason, true), Err(MoveError::RosterFull));
        assert_eq!(
            classify_join(&active("a", 1, 5), &SeasonTeamCtx { division_rank: 3, ..team() }, InSeason, true),
            Err(MoveError::DivisionRule { from: 1 })
        );
        assert_eq!(classify_join(&active("t", 2, 5), &team(), InSeason, true), Err(MoveError::SameTeam));
        assert!(!meets_roster_minimum(3));
        assert_eq!(MoveError::DivisionRule { from: 2 }.to_string(), "un joueur de D2 ne peut rejoindre qu'une division ≤ D3");
        assert_eq!(MoveError::RosterMin.to_string(), "le roster passerait sous le minimum de 4 joueurs");
        assert!(meets_roster_minimum(4));
    }
}
