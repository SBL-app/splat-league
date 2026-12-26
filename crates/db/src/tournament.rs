//! Tournois (SPEC §6) : une saison sans phase régulière, dont l'unique division porte un tableau ouvert à toutes les
//! équipes inscrites. Une fois démarré, un tournoi avance comme des playoffs ([`crate::playoffs`]), mais sans rythme hebdomadaire :
//! les tours s'enchaînent le même jour. Une ligne de `weeks` par tour en porte les cartes.
//!
//! Contrat : réservé au rôle admin, contrôlé par l'appelant.

use std::collections::HashSet;

use jiff::{SignedDuration, Timestamp};
use splat_core::playoffs::{Bracket, PickbanFrom, PlayoffConfig, PlayoffFormat};
use splat_core::roster::meets_roster_minimum;
use splat_core::time::WeekBounds;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::admin::{create_division_on, load_organization, load_season, lock_season_registration};
use crate::playoffs::{create_weeks_and_matches, write_config};
use crate::preseason::{PreviousPlacement, previous_placements};
use crate::week_config::draw_week_config;
use crate::{Db, Error, Result, Season, SeasonKind, SeasonStatus, SqlDate, ts};

/// Nom de la division unique d'un tournoi.
const DIVISION_NAME: &str = "Tableau";

/// Durée d'un tour, comptée du début du tournoi ou, ensuite, de l'ouverture du tour ([`crate::playoffs`]). Au-delà, un match
/// pas encore joué est signalé au staff et le bot n'annonce plus rien.
const MAX_DURATION: SignedDuration = SignedDuration::from_hours(7 * 24);

/// Jour de `at` dans le fuseau de l'organisation.
async fn local_day(conn: &mut PgConnection, organization_id: Uuid, at: Timestamp) -> Result<SqlDate> {
    let tz = load_organization(conn, organization_id).await?.timezone;
    let zone = jiff::tz::TimeZone::get(&tz).map_err(|_| Error::InvalidTimezone(tz))?;
    Ok(at.to_zoned_datetime(zone).date().into())
}

/// Tournoi en brouillon, avec sa division (donc ses salons Discord), en élimination double.
pub async fn create_tournament(db: &Db, league_id: Uuid, name: &str, starts_at: Timestamp) -> Result<Season> {
    if name.trim().is_empty() {
        return Err(Error::InvalidSetting("name".into()));
    }
    let mut tx = db.begin().await?;
    let org = sqlx::query_scalar!("select organization_id from leagues where id = $1", league_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::LeagueNotFound)?;
    let day = local_day(&mut tx, org, starts_at).await?;
    let id = sqlx::query_scalar!(
        "insert into seasons (organization_id, league_id, name, kind, first_monday, starts_at)
         values ($1, $2, $3, 'tournament', $4, $5) returning id",
        org,
        league_id,
        name,
        day as _,
        ts(starts_at) as _
    )
    .fetch_one(&mut *tx)
    .await?;
    let season = load_season(&mut tx, id).await?;
    let division = create_division_on(&mut tx, &season, DIVISION_NAME, 1).await?;
    write_format(&mut tx, division.id, PlayoffFormat::Double).await?;
    tx.commit().await?;
    Ok(season)
}

async fn write_format(conn: &mut PgConnection, division_id: Uuid, format: PlayoffFormat) -> Result<()> {
    sqlx::query!("update divisions set playoff_format = $2 where id = $1", division_id, format.code()).execute(conn).await?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TournamentTeam {
    pub season_team_id: Uuid,
    pub name: String,
    pub roster_size: i64,
    /// Dernière saison terminée de la ligue.
    pub previous: Option<PreviousPlacement>,
}

impl TournamentTeam {
    /// Assez de joueurs pour participer.
    pub fn eligible(&self) -> bool {
        meets_roster_minimum(self.roster_size)
    }
}

/// Un tournoi pas encore démarré.
#[derive(Debug, Clone)]
pub struct TournamentSetup {
    pub division_id: Uuid,
    pub format: PlayoffFormat,
    /// Toutes les inscrites, la mieux classée d'abord.
    pub teams: Vec<TournamentTeam>,
    /// Heure de début, ou maintenant si elle est passée.
    pub starts_at: Timestamp,
    /// Phase à partir de laquelle on joue en pick/ban ; `None` : jamais.
    pub pickban_from: Option<PickbanFrom>,
    /// Nombre de tours ; `None` s'il n'y a pas assez d'équipes pour démarrer.
    pub rounds: Option<i32>,
    /// Équipes exemptées du premier tour (les premières de la liste).
    pub exempt: usize,
}

impl TournamentSetup {
    pub fn eligible(&self) -> impl Iterator<Item = &TournamentTeam> {
        self.teams.iter().filter(|t| t.eligible())
    }

    /// Matchs du premier tour en pick/ban, si le tournoi peut démarrer.
    pub fn pickban_title(&self) -> Option<String> {
        let bracket = Bracket::new(self.config()).ok()?;
        Some(bracket.round_title(bracket.pickban_round(self.pickban_from?)))
    }

    fn config(&self) -> PlayoffConfig {
        PlayoffConfig { teams: self.eligible().count(), format: self.format }
    }
}

/// Ordre enregistré, puis équipes pas encore ordonnées : place dans la dernière saison terminée de la ligue (division, puis
/// rang final), et enfin ordre d'inscription.
async fn setup_on(conn: &mut PgConnection, season: &Season, now: Timestamp) -> Result<TournamentSetup> {
    let division = sqlx::query!("select id, playoff_format from divisions where season_id = $1 and kind = 'division'", season.id)
        .fetch_one(&mut *conn)
        .await?;
    let previous = previous_placements(&mut *conn, season.league_id, season.first_monday).await?;
    let rows = sqlx::query!(
        r#"select st.id, st.team_id, st.playoff_seed, t.name,
                  (select count(*) from roster_entries re where re.season_team_id = st.id and re.left_at is null) as "size!"
           from season_teams st join teams t on t.id = st.team_id where st.season_id = $1 order by st.created_at, st.id"#,
        season.id
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut teams: Vec<_> = rows
        .into_iter()
        .map(|r| {
            let previous = previous.get(&r.team_id).cloned();
            let place = previous.as_ref().map_or((i32::MAX, 0), |p| (p.division_rank, p.rank));
            let key = (r.playoff_seed.unwrap_or(i32::MAX), place);
            (key, TournamentTeam { season_team_id: r.id, name: r.name, roster_size: r.size, previous })
        })
        .collect();
    teams.sort_by_key(|t| t.0); // stable : ordre d'inscription à égalité
    let mut setup = TournamentSetup {
        division_id: division.id,
        format: PlayoffFormat::parse(&division.playoff_format).unwrap_or(PlayoffFormat::Double),
        teams: teams.into_iter().map(|t| t.1).collect(),
        starts_at: season.starts_at.map_or(now, |t| t.to_jiff().max(now)),
        pickban_from: season.pickban_from.as_deref().and_then(PickbanFrom::parse),
        rounds: None,
        exempt: 0,
    };
    if let Ok(bracket) = Bracket::new(setup.config()) {
        setup.rounds = Some(bracket.rounds());
        let teams = setup.config().teams;
        setup.exempt = teams.next_power_of_two() - teams;
    }
    Ok(setup)
}

/// `None` pour une saison ou un tournoi déjà démarré.
pub async fn tournament_setup(db: &Db, season_id: Uuid, now: Timestamp) -> Result<Option<TournamentSetup>> {
    let mut conn = db.acquire().await?;
    let season = load_season(&mut conn, season_id).await?;
    if ensure_not_started(&season).is_err() {
        return Ok(None);
    }
    setup_on(&mut conn, &season, now).await.map(Some)
}

fn ensure_not_started(season: &Season) -> Result<()> {
    match (season.kind, season.status) {
        (SeasonKind::Season, _) => Err(Error::SeasonNotFound),
        (_, SeasonStatus::Draft | SeasonStatus::Registration) => Ok(()),
        (_, s) => Err(Error::SeasonNotEditable(s)),
    }
}

/// Réglages d'un tournoi, modifiables jusqu'au démarrage.
#[derive(Debug, Clone, Copy)]
pub struct TournamentSettings {
    pub starts_at: Timestamp,
    pub format: PlayoffFormat,
    /// `None` : cartes imposées partout.
    pub pickban_from: Option<PickbanFrom>,
}

/// Réglages et têtes de série, la meilleure d'abord. Une équipe absente d'`order` (inscrite entre-temps) passe à la suite.
pub async fn save_tournament_setup(db: &Db, season_id: Uuid, settings: TournamentSettings, order: &[Uuid]) -> Result<()> {
    let TournamentSettings { starts_at, format, pickban_from } = settings;
    if order.iter().collect::<HashSet<_>>().len() != order.len() {
        return Err(Error::InvalidSetting("une équipe figure deux fois dans les têtes de série".into()));
    }
    let mut tx = db.begin().await?;
    lock_season_registration(&mut tx, season_id).await?;
    let season = load_season(&mut tx, season_id).await?;
    ensure_not_started(&season)?;
    let known = sqlx::query_scalar!("select id from season_teams where season_id = $1", season_id).fetch_all(&mut *tx).await?;
    if let Some(id) = order.iter().find(|id| !known.contains(id)) {
        return Err(Error::UnknownSeasonTeam(*id));
    }
    sqlx::query!("update season_teams set playoff_seed = array_position($2::uuid[], id) where season_id = $1", season_id, order)
        .execute(&mut *tx)
        .await?;
    let division = sqlx::query_scalar!("select id from divisions where season_id = $1 and kind = 'division'", season_id)
        .fetch_one(&mut *tx)
        .await?;
    write_format(&mut tx, division, format).await?;
    let day = local_day(&mut tx, season.organization_id, starts_at).await?;
    sqlx::query!(
        "update seasons set starts_at = $2, first_monday = $3, pickban_from = $4 where id = $1",
        season_id,
        ts(starts_at) as _,
        day as _,
        pickban_from.map(PickbanFrom::code)
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Démarrage par un admin, pendant les inscriptions : les ferme, fige les têtes de série et crée les tours, déjà
/// configurés ([`draw_week_config`]), et les matchs du premier. Une équipe de moins de 4 joueurs ne participe pas.
/// Renvoie (tours, matchs).
pub async fn start_tournament(db: &Db, season_id: Uuid, now: Timestamp) -> Result<(usize, usize)> {
    let mut tx = db.begin().await?;
    // Même verrou que l'inscription d'une équipe.
    lock_season_registration(&mut tx, season_id).await?;
    let season = load_season(&mut tx, season_id).await?;
    ensure_not_started(&season)?;
    if season.status != SeasonStatus::Registration {
        return Err(Error::SeasonNotEditable(season.status));
    }
    let setup = setup_on(&mut tx, &season, now).await?;
    let teams: Vec<Uuid> = setup.eligible().map(|t| t.season_team_id).collect();
    let rounds = setup.rounds.ok_or(Error::TournamentSize(teams.len()))?;
    let bounds =
        |index| WeekBounds { index, starts_at: setup.starts_at, ends_at: setup.starts_at + MAX_DURATION, is_catchup: false };
    let weeks: Vec<WeekBounds> = (1..=rounds).map(bounds).collect();
    // Places 1 à N ; NULL et sans division pour les équipes qui ne participent pas.
    sqlx::query!(
        "update season_teams set playoff_seed = array_position($2::uuid[], id),
                division_id = case when id = any($2) then $3::uuid end where season_id = $1",
        season_id,
        &teams,
        setup.division_id
    )
    .execute(&mut *tx)
    .await?;
    write_config(&mut tx, setup.division_id, Some(setup.config())).await?;
    let created = create_weeks_and_matches(&mut tx, setup.division_id, &weeks).await?;
    let bracket = Bracket::new(setup.config())?;
    let pickban = setup.pickban_from.map(|p| bracket.pickban_round(p));
    let rounds =
        sqlx::query!("select id, index from weeks where division_id = $1", setup.division_id).fetch_all(&mut *tx).await?;
    for r in rounds {
        draw_week_config(&mut tx, r.id, pickban.is_some_and(|first| r.index >= first)).await?;
    }
    sqlx::query!("update seasons set status = 'running' where id = $1", season_id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok((weeks.len(), created))
}
