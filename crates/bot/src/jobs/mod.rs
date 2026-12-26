//! Tâches planifiées du bot (décision #56) : une boucle de 60 s, un registre de tâches idempotentes.
//!
//! Ajouter une tâche = écrire une fonction `async fn(JobCtx) -> anyhow::Result<()>` et l'ajouter à [`registry`].
//! L'idempotence repose sur l'état en base : un redémarrage rattrape ce qui a été manqué.

mod playoffs;
mod preseason;
pub mod reminders;
mod score_auto_validation;
mod week_deadline;
pub mod week_start;
pub mod weekly_standings;

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use jiff::Timestamp;
use poise::serenity_prelude as serenity;
use splat_db::Db;
use tokio::sync::watch;
use tokio::time::{Interval, MissedTickBehavior};

const PERIOD: Duration = Duration::from_secs(60);
/// Période des tâches à délai court ([`fast_registry`]) : un délai de pick/ban est respecté à 5 s près.
pub const FAST_PERIOD: Duration = Duration::from_secs(5);

/// Ce que reçoit une tâche à chaque tour. `http` est `None` hors Discord (tests).
#[derive(Clone)]
pub struct JobCtx {
    pub db: Db,
    pub http: Option<Arc<serenity::Http>>,
    pub now: Timestamp,
}

pub type JobFuture = Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send>>;

pub struct Job {
    pub name: &'static str,
    pub run: Box<dyn Fn(JobCtx) -> JobFuture + Send + Sync>,
}

impl Job {
    pub fn new<F, Fut>(name: &'static str, run: F) -> Self
    where
        F: Fn(JobCtx) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        Job { name, run: Box::new(move |ctx| Box::pin(run(ctx))) }
    }
}

/// Les tâches de production : un ticket qui en ajoute une complète cette liste.
pub fn registry() -> Vec<Job> {
    vec![
        Job::new("score-auto-validation", score_auto_validation::run),
        // Échéance avant brouillon : la semaine suivante voit les matchs de la précédente déjà « non joués ».
        Job::new("preseason-deadline", preseason::deadline),
        Job::new("preseason-draft", preseason::draft),
        Job::new("preseason-minimum", preseason::minimum),
        Job::new("week-deadline", week_deadline::run),
        // Après la validation automatique et l'échéance : un match décidé à ce tour fait avancer le tableau au même
        // tour ; avant `week-start`, qui crée les fils des nouveaux matchs.
        Job::new("playoffs-advance", playoffs::run),
        Job::new("weekly-standings", weekly_standings::run),
        Job::new("thursday-nudge", reminders::run_nudge),
        Job::new("match-reminder", reminders::run_reminder),
        // Après `week-deadline` : les matchs reportés ont rejoint le rattrapage avant son annonce. En dernier : beaucoup
        // d'appels Discord (fils, membres), qui ne retardent ainsi que le tour suivant.
        Job::new("week-start", week_start::run),
        Job::new("thread-members", week_start::run_members),
    ]
}

/// Tâches à délai court, sur leur propre boucle de [`FAST_PERIOD`].
pub fn fast_registry() -> Vec<Job> {
    vec![Job::new("pickban-timeouts", crate::pickban::run_timeouts)]
}

/// Tournois, où le match suivant se joue tout de suite : crée les matchs dont les équipes viennent d'être connues, puis
/// ouvre leurs fils. Boucle à part de [`FAST_PERIOD`] : ouvrir des fils est lent et retarderait les délais de pick/ban.
pub fn tournament_registry() -> Vec<Job> {
    vec![Job::new("tournament-advance", playoffs::run), Job::new("tournament-start", week_start::run_tournaments)]
}

/// Un tour : chaque tâche tourne dans sa propre tâche tokio, donc une erreur ou une panique
/// est journalisée sans empêcher les suivantes. Renvoie les noms des tâches en échec.
pub async fn run_tick(jobs: &[Job], ctx: &JobCtx) -> Vec<&'static str> {
    let mut failed = vec![];
    for job in jobs {
        match tokio::spawn((job.run)(ctx.clone())).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                tracing::warn!("tâche {} en échec : {e:#}", job.name);
                failed.push(job.name);
            }
            Err(e) => {
                tracing::error!("tâche {} interrompue : {e}", job.name);
                failed.push(job.name);
            }
        }
    }
    failed
}

/// Boucle de 60 s jusqu'à `stop`. Le tour s'exécute dans la boucle : s'il dépasse la période,
/// les ticks manqués sont sautés (jamais deux tours en parallèle).
pub async fn run(db: Db, http: Option<Arc<serenity::Http>>, jobs: Vec<Job>, stop: watch::Receiver<bool>) {
    run_every(PERIOD, db, http, jobs, stop).await
}

/// Comme [`run`], avec une autre période.
pub async fn run_every(
    period: Duration,
    db: Db,
    http: Option<Arc<serenity::Http>>,
    jobs: Vec<Job>,
    mut stop: watch::Receiver<bool>,
) {
    let mut interval: Interval = tokio::time::interval(period);
    interval.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = interval.tick() => {}
            _ = stop.changed() => {}
        }
        if *stop.borrow() {
            return;
        }
        run_tick(&jobs, &JobCtx { db: db.clone(), http: http.clone(), now: Timestamp::now() }).await;
    }
}
