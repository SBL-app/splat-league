//! Relance du jeudi et rappel 1 h avant le match (SPEC §7, #94), dans le fil du match.
//! Un match sans fil (début de semaine pas encore passé) attend le tour suivant. Message envoyé puis marqué :
//! un crash entre les deux peut seulement le redoubler.

use jiff::tz::TimeZone;
use splat_core::time::thursday;
use splat_db::Db;
use splat_db::notices::team_target;
use splat_db::reminders::{mark_nudge_sent, mark_reminder_sent, nudge_candidates, reminder_candidates};

use super::JobCtx;
use super::week_start::{at, zoned};
use crate::messages::{Message, Messenger, SerenityMessenger, user_mention};

pub async fn run_nudge(ctx: JobCtx) -> anyhow::Result<()> {
    let Some(http) = ctx.http.clone() else { return Ok(()) };
    send_nudges(&ctx.db, &SerenityMessenger(http), ctx.now).await.map(|_| ())
}

pub async fn run_reminder(ctx: JobCtx) -> anyhow::Result<()> {
    let Some(http) = ctx.http.clone() else { return Ok(()) };
    send_reminders(&ctx.db, &SerenityMessenger(http), ctx.now).await.map(|_| ())
}

/// Message mentionnant `users` (snowflakes seulement), suivi de `text`.
fn mentioning(users: Vec<String>, text: &str) -> Message {
    let users: Vec<String> = users.into_iter().filter(|u| user_mention(u).is_some()).collect();
    let mentions: Vec<String> = users.iter().filter_map(|u| user_mention(u)).collect();
    let mut msg = Message::new(format!("{} {text}", mentions.join(" ")).trim_start().to_string());
    msg.users = users;
    msg
}

/// Relance les capitaines des matchs non planifiés dès le jeudi 00:00 de leur semaine. Renvoie le nombre de relances.
pub async fn send_nudges<M: Messenger>(db: &Db, gw: &M, now: jiff::Timestamp) -> anyhow::Result<usize> {
    let (mut done, mut failed) = (0, 0);
    for c in nudge_candidates(db, now).await? {
        let tz = TimeZone::get(&c.timezone).unwrap_or(TimeZone::UTC);
        if now < thursday(c.week_starts_at.to_jiff(), &tz) {
            continue;
        }
        let result = async {
            let mut captains = team_target(db, c.team_a_id).await?.captains;
            captains.extend(team_target(db, c.team_b_id).await?.captains);
            let text = if c.preseason {
                "Aucun créneau fixé : proposez-en un. Sans horaire avant dimanche soir, le match passera « non joué »."
            } else {
                "Aucun créneau fixé : proposez-en un. Sans horaire avant dimanche soir, l'échéance de la semaine s'appliquera (report, forfait ou décision du staff)."
            };
            gw.post_to_channel(&c.thread_id, &mentioning(captains, text)).await?;
            mark_nudge_sent(db, c.match_id, now).await?;
            anyhow::Ok(())
        };
        match result.await {
            Ok(()) => done += 1,
            Err(e) => {
                tracing::warn!("relance du match {} en échec : {e:#}", c.match_id);
                failed += 1;
            }
        }
    }
    anyhow::ensure!(failed == 0, "{failed} relance(s) en échec");
    Ok(done)
}

/// Rappelle aux deux rosters un match qui commence dans l'heure (tout de suite s'il a été fixé moins d'une heure
/// avant). Renvoie le nombre de rappels.
pub async fn send_reminders<M: Messenger>(db: &Db, gw: &M, now: jiff::Timestamp) -> anyhow::Result<usize> {
    let (mut done, mut failed) = (0, 0);
    for c in reminder_candidates(db, now).await? {
        let tz = TimeZone::get(&c.timezone).unwrap_or(TimeZone::UTC);
        let text = format!("Rappel : votre match commence dans moins d'une heure ({}).", at(&zoned(c.scheduled_at, &tz)));
        let result = async {
            gw.post_to_channel(&c.thread_id, &mentioning(c.members, &text)).await?;
            mark_reminder_sent(db, c.match_id, now).await?;
            anyhow::Ok(())
        };
        match result.await {
            Ok(()) => done += 1,
            Err(e) => {
                tracing::warn!("rappel du match {} en échec : {e:#}", c.match_id);
                failed += 1;
            }
        }
    }
    anyhow::ensure!(failed == 0, "{failed} rappel(s) en échec");
    Ok(done)
}
