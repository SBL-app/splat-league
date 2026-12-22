//! Semaines de pré-saison vues du back-office : brouillon, publication, intentions et avertissements (SPEC §16).
//!
//! Contrat : réservé au rôle admin, contrôlé par l'appelant. Rien de ce module n'est public.

use uuid::Uuid;

use crate::preseason::{DraftWeek, container_id, draft_warnings};
use crate::{Db, MatchIntent, MatchStatus, Result, Ts, ts};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreseasonWeekState {
    /// Pas encore de brouillon.
    Upcoming,
    /// Brouillon généré, même vide.
    Draft,
    Published,
}

#[derive(Debug, Clone)]
pub struct ProposedMatchView {
    pub id: Uuid,
    pub team_a_id: Uuid,
    pub team_a: String,
    pub team_b_id: Uuid,
    pub team_b: String,
    pub intent: MatchIntent,
    pub status: MatchStatus,
    pub scheduled_at: Option<Ts>,
}

#[derive(Debug, Clone)]
pub struct PreseasonWeekView {
    pub index: i32,
    pub starts_at: Ts,
    pub ends_at: Ts,
    pub state: PreseasonWeekState,
    /// Semaine finie : plus de brouillon, d'échange ni de publication.
    pub over: bool,
    /// Cartes imposées définies.
    pub maps_ready: bool,
    pub matches: Vec<ProposedMatchView>,
    pub rest: Option<(Uuid, String)>,
    /// Matchs libres acceptés dans la semaine.
    pub free_matches: i64,
    /// D'un brouillon seulement, recalculés à chaque lecture.
    pub warnings: Vec<String>,
}

impl PreseasonWeekView {
    /// Équipes échangeables, par ordre alphabétique : tout le brouillon, ou les matchs encore à planifier une fois publiée.
    pub fn swappable(&self) -> Vec<(Uuid, &str)> {
        if self.over || self.state == PreseasonWeekState::Upcoming {
            return vec![];
        }
        let mut teams: Vec<(Uuid, &str)> = self
            .matches
            .iter()
            .filter(|m| m.status == MatchStatus::Unscheduled)
            .flat_map(|m| [(m.team_a_id, m.team_a.as_str()), (m.team_b_id, m.team_b.as_str())])
            .chain(self.rest.iter().map(|(id, name)| (*id, name.as_str())))
            .collect();
        teams.sort_by_key(|t| t.1.to_lowercase());
        // Un seul match sans repos : personne avec qui échanger.
        if teams.len() < 3 { vec![] } else { teams }
    }
}

/// Semaines de la pré-saison, dans l'ordre. Vide tant que le conteneur n'est pas créé.
pub async fn preseason_weeks(db: &Db, season_id: Uuid, now: jiff::Timestamp) -> Result<Vec<PreseasonWeekView>> {
    let mut conn = db.acquire().await?;
    let Some(container) = container_id(&mut conn, season_id).await? else { return Ok(vec![]) };
    let weeks = sqlx::query!(
        r#"select w.id, w.organization_id, w.index, w.starts_at as "starts_at: Ts", w.ends_at as "ends_at: Ts",
                  (w.drafted_at is not null) as "drafted!", (w.published_at is not null) as "published!", w.ends_at < $2 as "over!",
                  (select count(*) from week_games g where g.week_id = w.id) = 7 as "maps_ready!",
                  (select count(*) from matches m where m.week_id = w.id and m.preseason_origin = 'free') as "free!",
                  b.season_team_id as "rest_id?", t.name as "rest_name?"
           from weeks w
           left join preseason_byes b on b.week_id = w.id
           left join season_teams st on st.id = b.season_team_id left join teams t on t.id = st.team_id
           where w.division_id = $1 order by w.index"#,
        container,
        ts(now) as Ts
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut out = vec![];
    for w in weeks {
        let matches = sqlx::query_as!(
            ProposedMatchView,
            r#"select m.id, m.team_a_id, ta.name as team_a, m.team_b_id, tb.name as team_b,
                      m.preseason_intent as "intent!: MatchIntent", m.status as "status: MatchStatus", m.scheduled_at as "scheduled_at: Ts"
               from matches m
               join season_teams sa on sa.id = m.team_a_id join teams ta on ta.id = sa.team_id
               join season_teams sb on sb.id = m.team_b_id join teams tb on tb.id = sb.team_id
               where m.week_id = $1 and m.preseason_origin = 'proposed'
               order by least(sa.preseason_seed, sb.preseason_seed) nulls last, ta.name"#,
            w.id
        )
        .fetch_all(&mut *conn)
        .await?;
        let state = match (w.published, w.drafted) {
            (true, _) => PreseasonWeekState::Published,
            (_, true) => PreseasonWeekState::Draft,
            _ => PreseasonWeekState::Upcoming,
        };
        let rest = w.rest_id.zip(w.rest_name);
        let warnings = if state == PreseasonWeekState::Draft && !w.over {
            let week = DraftWeek {
                organization_id: w.organization_id,
                container,
                id: w.id,
                index: w.index,
                drafted: w.drafted,
                published: w.published,
            };
            let pairs: Vec<(Uuid, Uuid)> = matches.iter().map(|m| (m.team_a_id, m.team_b_id)).collect();
            draft_warnings(&mut conn, season_id, &week, &pairs, rest.as_ref().map(|r| r.0), now).await?
        } else {
            vec![]
        };
        out.push(PreseasonWeekView {
            index: w.index,
            starts_at: w.starts_at,
            ends_at: w.ends_at,
            state,
            over: w.over,
            maps_ready: w.maps_ready,
            matches,
            rest,
            free_matches: w.free,
            warnings,
        });
    }
    Ok(out)
}
