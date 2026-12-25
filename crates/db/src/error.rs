use uuid::Uuid;

use crate::SeasonStatus;

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Erreurs des services. Les messages sont en français : le site et le bot peuvent les afficher tels quels.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Sqlx(#[from] sqlx::Error),

    #[error("organisation introuvable")]
    OrganizationNotFound,
    #[error("ligue introuvable")]
    LeagueNotFound,
    #[error("saison introuvable")]
    SeasonNotFound,
    #[error("division introuvable")]
    DivisionNotFound,
    #[error("équipe introuvable")]
    TeamNotFound,
    #[error("semaine introuvable")]
    WeekNotFound,
    #[error("match introuvable ou non planifié")]
    MatchNotFound,
    #[error("joueur introuvable")]
    PlayerNotFound,
    #[error("utilisateur(s) introuvable(s) : {0}")]
    UserNotFound(String),

    #[error("paramètre invalide : {0}")]
    InvalidSetting(String),
    #[error("fuseau horaire inconnu : {0}")]
    InvalidTimezone(String),
    #[error("fuseau verrouillé par une saison en inscription ou en cours")]
    TimezoneLocked,
    #[error("la date doit être un lundi : {0}")]
    NotAMonday(String),
    #[error("transition de statut interdite : {0}")]
    InvalidTransition(String),
    #[error("saison pas prête : {}", .0.join(" ; "))]
    SeasonNotReady(Vec<String>),
    #[error("matchs non terminés : {}", .0.join(" ; "))]
    SeasonNotFinished(Vec<String>),
    #[error("seules des équipes d'un même groupe encore à égalité peuvent se départager")]
    NotTied,
    #[error("ces matchs de départage existent déjà et ne sont pas terminés")]
    TiebreakExists,
    #[error("le statut « {0:?} » de la saison interdit cette modification")]
    SeasonNotEditable(SeasonStatus),

    #[error("rang déjà pris : {0}")]
    RankTaken(i32),
    #[error("le rang doit être un entier ≥ 1")]
    InvalidRank,
    #[error("la division a un calendrier ou des équipes placées")]
    DivisionNotEmpty,
    #[error("la division a déjà un calendrier")]
    ScheduleExists,
    #[error("un match a déjà quitté l'état « non planifié »")]
    ScheduleStarted,
    #[error("la division a {0} équipe(s), il en faut au moins 2")]
    NotEnoughTeams(usize),
    #[error("équipe inscrite {0} inconnue ou d'une autre saison")]
    UnknownSeasonTeam(Uuid),
    #[error("l'équipe {season_team_id} n'a que {size} joueur(s) actif(s), placement impossible")]
    RosterTooSmall { season_team_id: Uuid, size: i64 },

    #[error("inscriptions closes")]
    RegistrationClosed,
    #[error("les inscriptions sont encore ouvertes : un lien exceptionnel ne sert qu'après leur fermeture")]
    RegistrationStillOpen,
    #[error("lien d'inscription invalide, expiré, annulé ou déjà utilisé")]
    InvalidRegistrationLink,
    #[error("nom d'équipe déjà pris : {0}")]
    TeamNameTaken(String),
    #[error("le nom d'équipe doit faire 2 à 32 caractères")]
    InvalidTeamName,
    #[error("pseudo en jeu manquant")]
    MissingInGameName,
    #[error("l'organisation impose l'import SplatNet 3 : au moins un joueur de l'équipe doit avoir lié son compte Nintendo")]
    ImportLinkRequired,
    #[error("déjà dans une équipe pour cette saison")]
    AlreadyInTeam,
    #[error("équipe déjà inscrite à cette saison")]
    AlreadyRegistered,
    #[error("pas membre actif de l'équipe")]
    NotAMember,
    #[error("impossible de retirer le dernier capitaine")]
    LastCaptain,
    #[error("pas capitaine de l'équipe")]
    NotCaptain,
    #[error("invitation invalide ou expirée")]
    InvalidInvite,
    #[error("en saison, les mouvements de roster passent par une demande validée par le staff")]
    UseRosterMove,
    #[error("règle de roster : {0}")]
    RosterRule(#[from] splat_core::roster::MoveError),
    #[error("pseudo en jeu invalide « {0} » : format attendu « nom#1234 »")]
    InvalidInGameName(String),

    #[error("report introuvable")]
    PostponementNotFound,
    #[error("ce report n'est pas dans l'état attendu")]
    PostponementWrongState,
    #[error("seul un match non planifié ou planifié peut être reporté")]
    MatchNotPostponable,
    #[error("le match est déjà en semaine de rattrapage")]
    AlreadyInCatchup,
    #[error("quota de reports atteint ou report déjà en attente")]
    PostponeQuota,
    #[error("mouvements de joueurs possibles uniquement à partir de la semaine 1 de la saison")]
    NotInSeason,
    #[error("le joueur a déjà un mouvement en attente pour cette saison")]
    MovePending,
    #[error("ancien joueur introuvable")]
    LegacyPlayerNotFound,
    #[error("cet ancien joueur est déjà rattaché à un autre compte")]
    LegacyPlayerLinked,
    #[error("trop de demandes en attente : attends la réponse du staff")]
    LegacyClaimLimit,
    #[error("demande introuvable ou déjà traitée")]
    LegacyClaimNotFound,
    #[error("mouvement introuvable")]
    MoveNotFound,
    #[error("seul le joueur concerné peut répondre à ce mouvement")]
    NotMovePlayer,
    #[error("ce match n'est pas planifiable dans cet état")]
    MatchNotSchedulable,
    #[error("le créneau doit tomber dans la semaine du match, dans le futur")]
    SlotOutOfWeek,
    #[error("le créneau doit tomber avant la fin de la pré-saison, dans le futur")]
    SlotAfterPreseason,
    #[error("créneau introuvable")]
    SlotNotFound,
    #[error("créneau plus ouvert ou dépassé")]
    SlotNotOpen,
    #[error("seul l'auteur peut retirer ce créneau")]
    NotSlotAuthor,

    #[error("configuration de semaine invalide : {0}")]
    InvalidWeekConfig(String),
    #[error("un match de la semaine a dépassé l'état « planifié » : règles figées")]
    WeekLocked,

    #[error("le match n'accepte plus de saisie de score")]
    MatchNotPlayable,
    #[error("semaine en pick/ban : les manches se saisissent pendant le pick/ban")]
    PickbanMatch,
    #[error("cartes de la semaine non configurées")]
    WeekNotConfigured,
    #[error("ce match n'est pas en pick/ban (semaine en cartes imposées ou non configurée)")]
    NotPickbanMatch,
    #[error("pick/ban : {0}")]
    PickbanRule(#[from] splat_core::pickban::PickBanError),
    #[error("score invalide : {0}")]
    InvalidScore(#[from] splat_core::score::ScoreError),
    #[error("pas capitaine de l'équipe adverse")]
    NotOpponentCaptain,
    #[error("la raison est obligatoire")]
    EmptyReason,

    #[error("la pré-saison n'est pas activée pour cette saison")]
    PreseasonNotEnabled,
    #[error("la pré-saison n'existe pas pour cette saison (ou cette semaine)")]
    PreseasonMissing,
    #[error("le premier seeding n'est pas enregistré")]
    PreseasonSeedingMissing,
    #[error("premier seeding figé : une semaine de pré-saison est déjà publiée")]
    PreseasonSeedingFrozen,
    #[error("la répartition en divisions s'ouvre à la publication de la dernière semaine de pré-saison, ou à la fin de celle-ci")]
    PreseasonDistributionClosed,
    #[error("le seeding ou le placement a été modifié entre-temps par un autre admin")]
    SeedingConflict,
    #[error("semaine de pré-saison déjà publiée")]
    PreseasonWeekPublished,
    #[error("cette semaine de pré-saison est terminée")]
    PreseasonWeekOver,
    #[error("aucun match proposé dans cette semaine : rien à publier")]
    PreseasonDraftEmpty,
    #[error("cartes imposées de la semaine non définies : définissez-les avant de publier")]
    PreseasonMapsMissing,
    #[error("pas de pick/ban en pré-saison : choisissez des cartes imposées")]
    PreseasonPickban,
    #[error("le brouillon de la semaine {0} serait supprimé : confirmation nécessaire")]
    PreseasonDraftRemoval(String),
    #[error("échange impossible : {0}")]
    PreseasonSwap(&'static str),
    #[error("matchs de pré-saison impossibles à proposer : {0}")]
    PreseasonProposal(#[from] splat_core::preseason::pairing::ProposalError),
    #[error("aucune pré-saison en cours : les matchs libres ne sont pas ouverts")]
    PreseasonNotInProgress,
    #[error("une équipe ne peut pas se défier elle-même")]
    SelfChallenge,
    #[error("les deux équipes ne sont pas inscrites à la même saison")]
    ChallengeOtherSeason,
    #[error("« {0} » n'a pas les 4 joueurs nécessaires à un match de pré-saison")]
    ChallengeRosterTooSmall(String),
    #[error("un défi est déjà en attente entre ces deux équipes")]
    ChallengeExists,
    #[error("cette équipe a refusé votre défi : vous pourrez la défier à nouveau à partir du {0}")]
    ChallengeCooldown(String),
    #[error("défi introuvable")]
    ChallengeNotFound,
    #[error("ce défi n'est plus en attente")]
    ChallengeNotPending,

    #[error(transparent)]
    Playoffs(PlayoffsError),
    #[error("indisponible pour un tournoi")]
    NotForTournament,
    /// Bornes : `splat_core::playoffs::{TOURNAMENT_MIN, TOURNAMENT_MAX}`.
    #[error("un tournoi se joue entre 3 et 64 équipes d'au moins 4 joueurs, il y en a {0}")]
    TournamentSize(usize),
    #[error("import : {0}")]
    Import(String),
    #[error("jeton chiffré invalide ou clé incorrecte")]
    Crypto,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PlayoffsError {
    #[error("les playoffs se jouent à 4, 6 ou 8 équipes")]
    InvalidSize,
    #[error("la division n'a pas assez d'équipes pour ces playoffs")]
    NotEnoughTeams,
    #[error("une égalité à la limite de qualification n'est pas tranchée : un match de départage est nécessaire")]
    UnresolvedTie,
    #[error("la saison n'est pas en cours")]
    SeasonNotRunning,
    #[error("cette division n'a pas de playoffs")]
    Disabled,
    #[error("les playoffs de cette division ont déjà démarré")]
    AlreadyStarted,
    /// Matchs restants.
    #[error("il reste {0} match(s) de phase régulière à terminer")]
    RegularSeasonNotOver(usize),
}

impl From<splat_core::playoffs::PlayoffError> for Error {
    fn from(e: splat_core::playoffs::PlayoffError) -> Self {
        use splat_core::playoffs::PlayoffError as P;
        Error::Playoffs(match e {
            P::InvalidSize => PlayoffsError::InvalidSize,
            P::NotEnoughTeams => PlayoffsError::NotEnoughTeams,
            P::UnresolvedTie => PlayoffsError::UnresolvedTie,
        })
    }
}
