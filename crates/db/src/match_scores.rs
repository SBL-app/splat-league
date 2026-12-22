//! Score des matchs terminés.

use std::collections::HashMap;

use splat_core::score::{ConcludedMatch, ConcludedStatus, Score, match_score};
use splat_core::{Game, Mode, Side};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::{Match, MatchStatus, Result};

/// Manches enregistrées des matchs donnés, par id de match.
pub async fn games_of(conn: &mut PgConnection, match_ids: &[Uuid]) -> Result<HashMap<Uuid, Vec<Game>>> {
    let rows = sqlx::query!("select match_id, number, mode, stage, winner from games where match_id = any($1)", match_ids)
        .fetch_all(conn)
        .await?;
    let mut out: HashMap<Uuid, Vec<Game>> = HashMap::new();
    for r in rows {
        let (Some(mode), Some(winner)) = (Mode::parse(&r.mode), Side::parse(&r.winner)) else { continue };
        out.entry(r.match_id).or_default().push(Game { number: r.number, mode, stage: r.stage, winner });
    }
    Ok(out)
}

/// Score des matchs terminés (validés ou forfait), par id de match.
pub async fn scores(conn: &mut PgConnection, ms: &[Match]) -> Result<HashMap<Uuid, Score>> {
    let done: Vec<&Match> = ms.iter().filter(|m| m.is_concluded()).collect();
    let ids: Vec<Uuid> = done.iter().map(|m| m.id).collect();
    let games = if ids.is_empty() { HashMap::new() } else { games_of(conn, &ids).await? };
    let mut out = HashMap::new();
    for m in done {
        let concluded = ConcludedMatch {
            status: if m.status == MatchStatus::Forfeit { ConcludedStatus::Forfeit } else { ConcludedStatus::Validated },
            forfeit_loser: m.forfeit_loser.as_deref().and_then(Side::parse),
            historical_score: m.historical_score_a.zip(m.historical_score_b),
        };
        let score = match_score(&concluded, games.get(&m.id).map(Vec::as_slice).unwrap_or(&[]))
            .map_err(|e| crate::Error::Import(format!("match {} terminé avec un score invalide : {e}", m.id)))?;
        out.insert(m.id, score);
    }
    Ok(out)
}

/// Matchs visibles d'une division (tous types ; pas les brouillons de pré-saison), dans l'ordre du tableau pour les playoffs.
pub async fn division_matches(conn: &mut PgConnection, division_id: Uuid) -> Result<Vec<Match>> {
    Ok(sqlx::query_as!(
        Match,
        r#"select id, organization_id, division_id, week_id, team_a_id, team_b_id,
                  kind as "kind: _", status as "status: _", scheduled_at as "scheduled_at: _",
                  forfeit_loser, playoff_round, playoff_position, historical_score_a, historical_score_b
           from matches m where division_id = $1 and match_visible(m)
           order by playoff_round nulls first, playoff_position nulls first, created_at, id"#,
        division_id
    )
    .fetch_all(conn)
    .await?)
}
