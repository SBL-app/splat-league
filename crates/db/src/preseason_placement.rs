//! Éligibilité à la saison régulière après la pré-saison et forçage par l'admin (SPEC §16). Le placement est dans
//! [`crate::second_seeding`].

use splat_core::preseason::eligibility::{
    EligibilityInput, EligibilityVerdict, check_preseason_eligibility, default_min_preseason_matches,
};
use splat_core::roster::ROSTER_MIN;
use uuid::Uuid;

use crate::admin::load_season;
use crate::bot_events::enqueue_bot_event;
use crate::{Db, Error, Result, SeasonStatus, Ts, ts};

/// Effet d'un appel à [`crate::second_seeding::validate_second_seeding`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlacementOutcome {
    /// Équipes placées (ou déplacées) dans une division.
    pub placed: usize,
    /// Équipes remises « à placer ».
    pub unplaced: usize,
    /// Divisions (id, nom) hors du nouveau découpage, par rang. Vides mais conservées : à
    /// supprimer à la main, une saison ne démarre pas avec une division vide.
    pub empty_divisions: Vec<(Uuid, String)>,
}

/// Minimum de matchs, ⌈semaines / 2⌉ si aucun n'est configuré ; 0 sans pré-saison (`weeks` = 0). Une pré-saison est
/// toujours obligatoire : la colonne `preseason_required` n'est plus lue (#242).
pub(crate) fn required_matches(weeks: i32, min_matches: Option<i32>) -> i64 {
    min_matches.map_or(default_min_preseason_matches(weeks as usize) as i64, i64::from)
}

/// Signale, une seule fois par équipe, celles qui ne peuvent plus atteindre le minimum avec les matchs qui leur restent :
/// événement `preseason.minimum_unreachable` `{season_id, season_team_id, played, min, over}` (`over` : pré-saison finie,
/// donc plus de match libre possible). Équipes à l'éligibilité forcée exclues. Renvoie le nombre d'équipes signalées.
///
/// `played` : les matchs que compte l'éligibilité ([`crate::second_seeding`]), forfaits compris, entre équipes du premier
/// seeding. Possibles : les matchs publiés ou libres encore à jouer ou à valider, un par semaine pas encore publiée (même
/// si le brouillon met l'équipe au repos), et les matchs terminés d'une équipe pas encore dans le seeding, qui compteront
/// une fois qu'elle y sera. Le total ne dépend ainsi ni du seeding ni d'un brouillon : l'alerte part aussi aux capitaines.
pub async fn warn_unreachable_minimum(db: &Db, now: jiff::Timestamp) -> Result<usize> {
    let mut tx = db.begin().await?;
    let teams = sqlx::query!(
        r#"select st.id, st.organization_id, st.season_id, s.preseason_rounds as "weeks!", s.preseason_min_matches,
                  (select count(*) from matches m where m.division_id = d.id and st.id in (m.team_a_id, m.team_b_id)
                     and m.status in ('validated', 'forfeit') and match_visible(m)
                     and not exists (select 1 from season_teams x where x.id in (m.team_a_id, m.team_b_id)
                                     and x.preseason_seed is null)) as "played!",
                  (select count(*) from matches m join weeks w on w.id = m.week_id
                   where m.division_id = d.id and st.id in (m.team_a_id, m.team_b_id) and match_visible(m) and case
                     when m.status in ('validated', 'forfeit') then exists (select 1 from season_teams x
                       where x.id in (m.team_a_id, m.team_b_id) and x.preseason_seed is null)
                     when m.status in ('unscheduled', 'scheduled', 'in_progress') then $1 <= case
                       when m.preseason_origin = 'free' then (select max(y.ends_at) from weeks y where y.division_id = d.id)
                       else w.ends_at end
                     else m.status <> 'not_played' end)
                  + (select count(*) from weeks w where w.division_id = d.id and w.published_at is null and w.ends_at >= $1)
                    as "possible!",
                  not exists (select 1 from weeks w where w.division_id = d.id and w.ends_at >= $1) as "over!"
           from season_teams st join seasons s on s.id = st.season_id
           join divisions d on d.season_id = s.id and d.kind = 'preseason'
           where s.status = 'registration' and s.preseason_rounds is not null and not st.preseason_forced
             and st.preseason_min_warned_at is null
           order by st.id"#,
        ts(now) as Ts
    )
    .fetch_all(&mut *tx)
    .await?;
    let mut warned = 0;
    for t in teams {
        let min = required_matches(t.weeks, t.preseason_min_matches);
        if t.played + t.possible >= min {
            continue;
        }
        // Deux bots en même temps (déploiement) : le second attend ici, puis ne trouve plus rien à marquer.
        let marked = sqlx::query!(
            "update season_teams set preseason_min_warned_at = $2
             where id = $1 and preseason_min_warned_at is null and not preseason_forced",
            t.id,
            ts(now) as Ts
        )
        .execute(&mut *tx)
        .await?;
        if marked.rows_affected() == 0 {
            continue;
        }
        let payload = serde_json::json!({
            "season_id": t.season_id, "season_team_id": t.id, "played": t.played, "min": min, "over": t.over,
        });
        enqueue_bot_event(&mut tx, t.organization_id, "preseason.minimum_unreachable", &payload).await?;
        warned += 1;
    }
    tx.commit().await?;
    Ok(warned)
}

pub(crate) fn eligibility_of(
    roster_size: i64,
    played_matches: i64,
    min_matches: i64,
    forced: bool,
) -> Result<EligibilityVerdict> {
    check_preseason_eligibility(&EligibilityInput { registered: true, roster_size, played_matches, min_matches, forced })
        .map_err(|e| Error::InvalidSetting(e.to_string()))
}

/// Forçage d'éligibilité par l'admin (#6 US 19) : contourne le minimum de matchs, pas le roster minimum.
/// Équipe de `season_id`, saison en brouillon ou en inscription.
pub async fn set_preseason_eligibility_override(
    db: &Db,
    season_id: Uuid,
    season_team_id: Uuid,
    forced: bool,
    by_user_id: Uuid,
) -> Result<()> {
    let mut tx = db.begin().await?;
    let season = load_season(&mut tx, season_id).await?;
    if !matches!(season.status, SeasonStatus::Draft | SeasonStatus::Registration) {
        return Err(Error::SeasonNotEditable(season.status));
    }
    if forced {
        // Le forçage ne contourne que le minimum de matchs : inutile (et trompeur) sous le roster minimum.
        let size = sqlx::query_scalar!(
            r#"select (select count(*) from roster_entries re where re.season_team_id = st.id and re.left_at is null) as "n!"
               from season_teams st where st.id = $1 and st.season_id = $2"#,
            season_team_id,
            season_id
        )
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::UnknownSeasonTeam(season_team_id))?;
        if size < ROSTER_MIN {
            return Err(Error::RosterTooSmall { season_team_id, size });
        }
    }
    let n = sqlx::query!(
        "update season_teams set preseason_forced = $3,
                preseason_forced_by = case when $3 then $4::uuid end,
                preseason_forced_at = case when $3 then now() end
         where id = $1 and season_id = $2",
        season_team_id,
        season_id,
        forced,
        by_user_id
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if n == 0 {
        return Err(Error::UnknownSeasonTeam(season_team_id));
    }
    tx.commit().await?;
    Ok(())
}
