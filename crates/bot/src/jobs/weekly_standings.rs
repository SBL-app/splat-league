//! Classement de la division posté dans `#résultats` au début de chaque semaine, à partir de la deuxième (#99).

use std::collections::BTreeMap;

use splat_db::notices::{StandingsDue, mark_standings_posted, standings_due};
use splat_db::{Db, WeekKind, standings};
use uuid::Uuid;

use super::JobCtx;
use crate::commandes::standings_table;
use crate::messages::{Message, Messenger, SerenityMessenger};

pub async fn run(ctx: JobCtx) -> anyhow::Result<()> {
    let Some(http) = ctx.http.clone() else { return Ok(()) };
    let site_url = std::env::var("SITE_URL").unwrap_or_default();
    post_due(&ctx.db, &SerenityMessenger(http), site_url.trim_end_matches('/'), ctx.now).await.map(|_| ())
}

fn title(w: &StandingsDue) -> String {
    if w.kind == WeekKind::Catchup && w.prev_kind != Some(WeekKind::Catchup) {
        "Classement avant le rattrapage".into()
    } else {
        format!("Classement après la semaine {}", w.index - 1)
    }
}

/// Poste, par division, la semaine due la plus récente ; les plus anciennes sont marquées sans envoi.
/// Une division en échec n'empêche pas les autres ; renvoie le nombre de messages envoyés.
pub async fn post_due<M: Messenger>(db: &Db, discord: &M, site_url: &str, now: jiff::Timestamp) -> anyhow::Result<usize> {
    let mut by_division: BTreeMap<Uuid, Vec<StandingsDue>> = BTreeMap::new();
    for w in standings_due(db, now).await? {
        by_division.entry(w.division_id).or_default().push(w);
    }
    let (mut sent, mut failed) = (0, 0);
    for (division_id, weeks) in by_division {
        match post_division(db, discord, site_url, division_id, &weeks, now).await {
            Ok(true) => sent += 1,
            Ok(false) => {}
            Err(e) => {
                tracing::warn!("classement de la division {division_id} non posté : {e:#}");
                failed += 1;
            }
        }
    }
    if failed > 0 {
        anyhow::bail!("{failed} division(s) en échec");
    }
    Ok(sent)
}

async fn post_division<M: Messenger>(
    db: &Db,
    discord: &M,
    site_url: &str,
    division_id: Uuid,
    weeks: &[StandingsDue],
    now: jiff::Timestamp,
) -> anyhow::Result<bool> {
    let latest = weeks.last().expect("au moins une semaine");
    let Some(channel) = &latest.results_channel_id else {
        tracing::info!("division {division_id} sans salon #résultats : classement différé");
        return Ok(false);
    };
    let Some(st) = standings::division_standings(db, division_id).await? else { return Ok(false) };
    let mut text = format!("**{}**\n{}", title(latest), standings_table(&st.rows));
    if !site_url.is_empty() {
        text += &format!("\n{site_url}/divisions/{division_id}");
    }
    discord.post_to_channel(channel, &Message::new(text)).await?;
    let ids: Vec<Uuid> = weeks.iter().map(|w| w.week_id).collect();
    mark_standings_posted(db, &ids, now).await?;
    Ok(true)
}
