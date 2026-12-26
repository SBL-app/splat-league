//! Playoffs d'une division (SPEC §6) : réglages, démarrage par un admin, création des matchs suivants.

use jiff::Timestamp;
use splat_core::playoffs::{Bracket, PLAYOFF_SIZES, PlayoffConfig, PlayoffMatch, qualified};
use splat_core::schedule::Pairing;
use splat_core::time::{WeekBounds, build_season_weeks, playoffs_first_monday};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::admin::{load_division, load_organization, load_season};
use crate::error::PlayoffsError as P;
use crate::match_scores::{division_matches, scores};
use crate::standings::division_standings_on;
use crate::week_config::copy_sibling_config;
use crate::{Db, Error, MatchKind, Result, SeasonStatus, ts};

/// Tableau d'une division : cases, qualifiées et matchs déjà créés.
#[derive(Debug, Clone)]
pub struct BracketState {
    pub config: PlayoffConfig,
    pub bracket: Bracket,
    /// Qualifiées (`season_teams.id`) dans l'ordre, vide avant le démarrage et pour des playoffs repris.
    pub seeds: Vec<Uuid>,
    /// Un élément par case.
    pub played: Vec<Option<PlayoffMatch<Uuid>>>,
    /// Identifiant du match de chaque case.
    pub match_ids: Vec<Option<Uuid>>,
}

impl BracketState {
    pub fn started(&self) -> bool {
        self.match_ids.iter().any(Option::is_some)
    }

    /// Tour en cours : (numéro, matchs conclus, matchs du tour) ; `None` avant le démarrage et une fois tout joué.
    pub fn progress(&self) -> Option<(i32, usize, usize)> {
        let round = self.bracket.current_round(&self.played).filter(|_| self.started())?;
        let slots = || (0..self.played.len()).filter(|&i| self.bracket.slots[i].round == round);
        let done = slots().filter(|&i| self.played[i].as_ref().is_some_and(|m| m.winner.is_some())).count();
        Some((round, done, slots().count()))
    }
}

/// `None` si la division n'a pas de playoffs.
pub(crate) async fn bracket_state_on(conn: &mut PgConnection, division_id: Uuid) -> Result<Option<BracketState>> {
    let Some(config) = load_division(&mut *conn, division_id).await?.playoffs() else { return Ok(None) };
    let bracket = Bracket::new(config)?;
    let seeds = sqlx::query_scalar!(
        "select id from season_teams where division_id = $1 and playoff_seed is not null order by playoff_seed",
        division_id
    )
    .fetch_all(&mut *conn)
    .await?;
    let ms: Vec<_> =
        division_matches(&mut *conn, division_id).await?.into_iter().filter(|m| m.kind == MatchKind::Playoff).collect();
    let by_id = scores(conn, &ms).await?;
    let (mut played, mut match_ids) = (vec![None; bracket.slots.len()], vec![None; bracket.slots.len()]);
    for m in ms {
        let Some(i) = m.playoff_round.zip(m.playoff_position).and_then(|(r, p)| bracket.find(r, p)) else { continue };
        match_ids[i] = Some(m.id);
        played[i] = Some(PlayoffMatch {
            pairing: Pairing { home: m.team_a_id, away: m.team_b_id },
            winner: by_id.get(&m.id).map(|s| s.winner),
        });
    }
    Ok(Some(BracketState { config, bracket, seeds, played, match_ids }))
}

/// Tableau affiché sur la page de la division.
pub async fn bracket_state(db: &Db, division_id: Uuid) -> Result<Option<BracketState>> {
    bracket_state_on(&mut *db.acquire().await?, division_id).await
}

/// Sérialise réglages, démarrage, avancement et corrections (`scores::lock_playoff_division`) d'une même division.
async fn lock_division(conn: &mut PgConnection, division_id: Uuid) -> Result<()> {
    sqlx::query!("select id from divisions where id = $1 for no key update", division_id).fetch_optional(conn).await?;
    Ok(())
}

async fn playoff_weeks(conn: &mut PgConnection, division_id: Uuid) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar!("select id from weeks where division_id = $1 and kind = 'playoff' order by index", division_id)
        .fetch_all(conn)
        .await?)
}

async fn team_count(conn: &mut PgConnection, division_id: Uuid) -> Result<usize> {
    let n = sqlx::query_scalar!(r#"select count(*) as "n!" from season_teams where division_id = $1"#, division_id)
        .fetch_one(conn)
        .await?;
    Ok(n as usize)
}

/// Les équipes d'une division ne changent plus une fois son calendrier généré : l'effectif doit alors suffire.
pub(crate) fn check_size(config: Option<PlayoffConfig>, teams: usize) -> Result<()> {
    match config {
        Some(c) if c.teams > teams => Err(Error::Playoffs(P::NotEnoughTeams)),
        _ => Ok(()),
    }
}

/// Les playoffs d'une division se jouent à 4, 6 ou 8 équipes ; un tournoi, à tout nombre d'équipes.
pub(crate) fn check_playoff_size(config: Option<PlayoffConfig>) -> Result<()> {
    if config.is_some_and(|c| !PLAYOFF_SIZES.contains(&c.teams)) { Err(Error::Playoffs(P::InvalidSize)) } else { Ok(()) }
}

/// Règle les playoffs d'une division (`None` = désactivés), jusqu'à leur démarrage. Avant le calendrier, l'effectif n'est
/// pas contrôlé : il le sera à la génération (`season::generate_division_schedule`).
pub async fn set_division_playoffs(db: &Db, division_id: Uuid, config: Option<PlayoffConfig>) -> Result<()> {
    let mut tx = db.begin().await?;
    lock_division(&mut tx, division_id).await?;
    let division = load_division(&mut tx, division_id).await?;
    let season = load_season(&mut tx, division.season_id).await?;
    if season.status == SeasonStatus::Finished {
        return Err(Error::SeasonNotEditable(season.status));
    }
    season.ensure_not_tournament()?;
    if !playoff_weeks(&mut tx, division_id).await?.is_empty() {
        return Err(Error::Playoffs(P::AlreadyStarted));
    }
    check_playoff_size(config)?;
    let scheduled = sqlx::query_scalar!(r#"select exists (select 1 from weeks where division_id = $1) as "x!""#, division_id)
        .fetch_one(&mut *tx)
        .await?;
    if scheduled {
        check_size(config, team_count(&mut tx, division_id).await?)?;
    }
    write_config(&mut tx, division_id, config).await?;
    tx.commit().await?;
    Ok(())
}

/// Enregistre les réglages ; le format d'une division sans playoffs reste tel quel.
pub(crate) async fn write_config(conn: &mut PgConnection, division_id: Uuid, config: Option<PlayoffConfig>) -> Result<()> {
    if let Some(c) = config {
        Bracket::new(c)?;
    }
    sqlx::query!(
        "update divisions set playoff_teams = $2, playoff_format = coalesce($3, playoff_format) where id = $1",
        division_id,
        config.map(|c| c.teams as i32),
        config.map(|c| c.format.code())
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Ce que ferait un démarrage maintenant.
#[derive(Debug, Clone)]
pub struct StartPlan {
    /// Qualifiées (`season_teams.id`, nom), la mieux classée d'abord.
    pub qualified: Vec<(Uuid, String)>,
    pub weeks: Vec<WeekBounds>,
}

#[derive(Debug, Clone)]
pub enum PlayoffsStatus {
    Started,
    Ready(StartPlan),
    /// Ce qui empêche de démarrer.
    Blocked(P),
}

async fn plan(conn: &mut PgConnection, division_id: Uuid, now: Timestamp) -> Result<StartPlan> {
    let division = load_division(&mut *conn, division_id).await?;
    let season = load_season(&mut *conn, division.season_id).await?;
    if season.status != SeasonStatus::Running {
        return Err(Error::Playoffs(P::SeasonNotRunning));
    }
    let config = division.playoffs().ok_or(Error::Playoffs(P::Disabled))?;
    if !playoff_weeks(&mut *conn, division_id).await?.is_empty() {
        return Err(Error::Playoffs(P::AlreadyStarted));
    }
    let left = division_matches(&mut *conn, division_id).await?.iter().filter(|m| !m.is_concluded()).count();
    if left > 0 {
        return Err(Error::Playoffs(P::RegularSeasonNotOver(left)));
    }
    let rows = division_standings_on(&mut *conn, division_id).await?.ok_or(Error::DivisionNotFound)?.rows;
    let ranked: Vec<_> = rows.into_iter().map(|l| ((l.row.team_id, l.team_name), l.row.rank)).collect();
    let qualified = qualified(&ranked, config.teams)?;
    let bracket = Bracket::new(config)?;

    let tz = load_organization(&mut *conn, season.organization_id).await?.timezone;
    let last_end =
        sqlx::query_scalar!(r#"select max(ends_at) as "end: crate::Ts" from weeks where division_id = $1"#, division_id)
            .fetch_one(conn)
            .await?
            .map_or(now, |t| t.to_jiff());
    let invalid = |e: splat_core::time::TimeError| Error::InvalidSetting(e.to_string());
    let monday = playoffs_first_monday(last_end, now, &tz).map_err(invalid)?;
    let weeks = build_season_weeks(&monday.to_string(), bracket.rounds(), 0, &tz).map_err(invalid)?;
    Ok(StartPlan { qualified, weeks })
}

/// État des playoffs d'une division réglée pour en avoir.
pub async fn playoffs_status(db: &Db, division_id: Uuid, now: Timestamp) -> Result<PlayoffsStatus> {
    match plan(&mut *db.acquire().await?, division_id, now).await {
        Ok(p) => Ok(PlayoffsStatus::Ready(p)),
        Err(Error::Playoffs(P::AlreadyStarted)) => Ok(PlayoffsStatus::Started),
        Err(Error::Playoffs(e)) => Ok(PlayoffsStatus::Blocked(e)),
        Err(e) => Err(e),
    }
}

/// Démarrage par un admin, phase régulière terminée : fige les qualifiées, crée une semaine par tour après les semaines
/// existantes et les matchs dont les équipes sont connues. Renvoie (semaines, matchs).
pub async fn start_playoffs(db: &Db, division_id: Uuid, now: Timestamp) -> Result<(usize, usize)> {
    let mut tx = db.begin().await?;
    // Saison d'abord : exclut une clôture et la création d'un match de départage pendant le démarrage.
    sqlx::query!(
        "select s.id from seasons s join divisions d on d.season_id = s.id where d.id = $1 for no key update of s",
        division_id
    )
    .fetch_optional(&mut *tx)
    .await?;
    lock_division(&mut tx, division_id).await?;
    let plan = plan(&mut tx, division_id, now).await?;
    for (seed, (team, _)) in (1..).zip(&plan.qualified) {
        sqlx::query!("update season_teams set playoff_seed = $2 where id = $1", team, seed).execute(&mut *tx).await?;
    }
    let created = create_weeks_and_matches(&mut tx, division_id, &plan.weeks).await?;
    tx.commit().await?;
    Ok((plan.weeks.len(), created))
}

/// Une semaine par tour, après celles de la division, et les matchs dont les équipes sont connues. Renvoie le nombre de
/// matchs. Places de qualification et réglages déjà enregistrés.
pub(crate) async fn create_weeks_and_matches(conn: &mut PgConnection, division_id: Uuid, weeks: &[WeekBounds]) -> Result<usize> {
    for b in weeks {
        let week = sqlx::query_scalar!(
            "insert into weeks (organization_id, division_id, index, starts_at, ends_at, kind)
             select organization_id, id, (select coalesce(max(index), 0) + 1 from weeks where division_id = $1), $2, $3, 'playoff'
             from divisions where id = $1 returning id",
            division_id,
            ts(b.starts_at) as _,
            ts(b.ends_at) as _
        )
        .fetch_one(&mut *conn)
        .await?;
        copy_sibling_config(&mut *conn, week).await?;
    }
    create_known_matches(conn, division_id).await
}

/// Crée les matchs manquants dont les deux équipes sont connues, chacun dans la semaine de son tour. Dans un tournoi, les
/// tours s'enchaînent : les matchs d'un tour se créent ensemble, une fois tous ceux du tour précédent conclus, et sont
/// planifiés d'office, à l'heure de début ou, ensuite, dès leur création.
async fn create_known_matches(conn: &mut PgConnection, division_id: Uuid) -> Result<usize> {
    let Some(state) = bracket_state_on(&mut *conn, division_id).await? else { return Ok(0) };
    let tournament = sqlx::query_scalar!(
        r#"select s.kind = 'tournament' as "t!" from divisions d join seasons s on s.id = d.season_id where d.id = $1"#,
        division_id
    )
    .fetch_one(&mut *conn)
    .await?;
    let mut new = state.bracket.to_create(&state.seeds, &state.played);
    if tournament {
        let current = state.bracket.current_round(&state.played);
        new.retain(|(i, _)| Some(state.bracket.slots[*i].round) == current);
    }
    if new.is_empty() {
        return Ok(0);
    }
    let weeks = playoff_weeks(&mut *conn, division_id).await?;
    for (i, p) in &new {
        let slot = state.bracket.slots[*i];
        let week =
            weeks.get(slot.round as usize - 1).ok_or_else(|| Error::InvalidSetting("semaine de playoffs manquante".into()))?;
        sqlx::query!(
            "insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id, kind,
                                  playoff_round, playoff_position, status, scheduled_at)
             select w.organization_id, w.division_id, w.id, w.id, $2, $3, 'playoff', $4, $5,
                    case when s.kind = 'tournament' then 'scheduled' else 'unscheduled' end::match_status,
                    case when s.kind = 'tournament' then greatest(w.starts_at, date_trunc('minute', now())) end
             from weeks w join divisions d on d.id = w.division_id join seasons s on s.id = d.season_id where w.id = $1",
            week,
            p.home,
            p.away,
            slot.round,
            slot.position
        )
        .execute(&mut *conn)
        .await?;
        if tournament {
            // Un tournoi peut s'étaler : chaque tour a sept jours à partir de son ouverture.
            sqlx::query!("update weeks set ends_at = greatest(ends_at, now() + interval '7 days') where id = $1", week)
                .execute(&mut *conn)
                .await?;
        }
    }
    Ok(new.len())
}

/// Divisions dont les playoffs sont en cours : semaines de playoffs créées, saison en cours, finale pas encore créée
/// (une semaine de playoffs par tour : le tour de la finale est leur nombre).
pub async fn divisions_in_playoffs(db: &Db) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar!(
        "select d.id from divisions d join seasons s on s.id = d.season_id
         where s.status = 'running' and exists (select 1 from weeks w where w.division_id = d.id and w.kind = 'playoff')
           and not exists (select 1 from matches m where m.division_id = d.id and m.kind = 'playoff'
                           and m.playoff_round >= (select count(*) from weeks w where w.division_id = d.id and w.kind = 'playoff'))
         order by d.id"
    )
    .fetch_all(db)
    .await?)
}

/// À appeler après chaque validation ou forfait d'un match de playoffs : crée les matchs dont les deux équipes viennent
/// d'être connues. Idempotent. Renvoie le nombre de matchs créés.
pub async fn advance_playoffs(db: &Db, division_id: Uuid) -> Result<usize> {
    let mut tx = db.begin().await?;
    // Sérialise les appels concurrents (staff et tâche du bot) : le second voit les matchs créés et ne fait rien. Même
    // verrou que les corrections du staff, pris avant tout verrou de match.
    lock_division(&mut tx, division_id).await?;
    let n = create_known_matches(&mut tx, division_id).await?;
    tx.commit().await?;
    Ok(n)
}

/// Un match déjà créé dépend-il du résultat de la case (`round`, `position`) ? Sans réglage de playoffs (données
/// incohérentes), tout match d'un tour suivant compte.
pub(crate) async fn has_next_match(conn: &mut PgConnection, division_id: Uuid, round: i32, position: i32) -> Result<bool> {
    let state = bracket_state_on(&mut *conn, division_id).await?;
    if let Some((s, slot)) = state.as_ref().and_then(|s| Some((s, s.bracket.find(round, position)?))) {
        return Ok(s.bracket.next(slot).any(|i| s.match_ids[i].is_some()));
    }
    Ok(sqlx::query_scalar!(
        r#"select exists (select 1 from matches where division_id = $1 and kind = 'playoff' and playoff_round > $2) as "x!""#,
        division_id,
        round
    )
    .fetch_one(conn)
    .await?)
}
