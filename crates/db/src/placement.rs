//! Placement des équipes inscrites dans les divisions.

use std::collections::{HashMap, HashSet};

use splat_core::roster::meets_roster_minimum;
use uuid::Uuid;

use sqlx::PgConnection;

use crate::admin::load_season;
use crate::{Db, Error, Result, Season, SeasonStatus};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviousDivision {
    pub season_name: String,
    pub division_name: String,
    pub rank: i32,
}

#[derive(Debug, Clone)]
pub struct PlacementRow {
    pub season_team_id: Uuid,
    pub team_name: String,
    pub roster_size: i64,
    pub previous_division: Option<PreviousDivision>,
}

#[derive(Debug, Clone)]
pub struct PlacementDivision {
    pub id: Uuid,
    pub name: String,
    pub rank: i32,
    pub has_schedule: bool,
    pub teams: Vec<PlacementRow>,
}

#[derive(Debug, Clone)]
pub struct PlacementBoard {
    pub season: Season,
    pub divisions: Vec<PlacementDivision>,
    pub unplaced: Vec<PlacementRow>,
}

pub async fn placement_board(db: &Db, season_id: Uuid) -> Result<PlacementBoard> {
    let mut conn = db.acquire().await?;
    let season = load_season(&mut conn, season_id).await?;
    let divs = sqlx::query!(
        r#"select d.id, d.name, d.rank, exists (select 1 from weeks w where w.division_id = d.id) as "scheduled!"
           from divisions d where d.season_id = $1 and d.organization_id = $2 and d.kind = 'division' order by d.rank"#,
        season_id,
        season.organization_id
    )
    .fetch_all(&mut *conn)
    .await?;
    let sts = sqlx::query!(
        r#"select st.id, st.team_id, st.division_id, t.name as team_name,
                  (select count(*) from roster_entries re where re.season_team_id = st.id and re.left_at is null) as "size!"
           from season_teams st join teams t on t.id = st.team_id
           where st.season_id = $1 and st.organization_id = $2 order by t.name"#,
        season_id,
        season.organization_id
    )
    .fetch_all(&mut *conn)
    .await?;
    let team_ids: Vec<Uuid> = sts.iter().map(|s| s.team_id).collect();
    // Saison précédente la plus récente où l'équipe était placée.
    let prev_rows = sqlx::query!(
        "select st.team_id, s.name as season_name, d.name as division_name, d.rank
         from season_teams st join seasons s on s.id = st.season_id join divisions d on d.id = st.division_id
         where st.organization_id = $1 and s.first_monday < $2 and st.team_id = any($3)
         order by s.first_monday desc",
        season.organization_id,
        season.first_monday as _,
        &team_ids
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut prev: HashMap<Uuid, PreviousDivision> = HashMap::new();
    for p in prev_rows {
        prev.entry(p.team_id).or_insert(PreviousDivision {
            season_name: p.season_name,
            division_name: p.division_name,
            rank: p.rank,
        });
    }
    let row = |s: &TeamRow| PlacementRow {
        season_team_id: s.id,
        team_name: s.team_name.clone(),
        roster_size: s.size,
        previous_division: prev.get(&s.team_id).cloned(),
    };
    let teams: Vec<TeamRow> = sts
        .into_iter()
        .map(|s| TeamRow { id: s.id, team_id: s.team_id, division_id: s.division_id, team_name: s.team_name, size: s.size })
        .collect();
    let in_division = |div: Option<Uuid>| teams.iter().filter(|t| t.division_id == div).map(row).collect::<Vec<_>>();
    Ok(PlacementBoard {
        divisions: divs
            .into_iter()
            .map(|d| PlacementDivision {
                teams: in_division(Some(d.id)),
                id: d.id,
                name: d.name,
                rank: d.rank,
                has_schedule: d.scheduled,
            })
            .collect(),
        unplaced: in_division(None),
        season,
    })
}

struct TeamRow {
    id: Uuid,
    team_id: Uuid,
    division_id: Option<Uuid>,
    team_name: String,
    size: i64,
}

/// Seule écriture de `season_teams.division_id`. Tout ou rien ; la dernière affectation d'une équipe l'emporte.
pub async fn assign_season_teams(db: &Db, season_id: Uuid, assignments: &[(Uuid, Option<Uuid>)]) -> Result<()> {
    let mut tx = db.begin().await?;
    let season = load_season(&mut tx, season_id).await?;
    if !matches!(season.status, SeasonStatus::Registration | SeasonStatus::Running) {
        return Err(Error::SeasonNotEditable(season.status));
    }
    assign_in_tx(&mut tx, &season, assignments).await?;
    tx.commit().await?;
    Ok(())
}

/// Corps de [`assign_season_teams`], sans la règle de statut (portée par l'appelant), dans sa transaction.
/// Renvoie (équipes placées, équipes remises « à placer ») par l'appel.
pub(crate) async fn assign_in_tx(
    tx: &mut PgConnection,
    season: &Season,
    assignments: &[(Uuid, Option<Uuid>)],
) -> Result<(usize, usize)> {
    let season_id = season.id;
    let current: HashMap<Uuid, Option<Uuid>> = sqlx::query!(
        "select id, division_id from season_teams where season_id = $1 and organization_id = $2",
        season_id,
        season.organization_id
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(|r| (r.id, r.division_id))
    .collect();
    let div_ids: HashSet<Uuid> = sqlx::query_scalar!(
        "select id from divisions where season_id = $1 and organization_id = $2 and kind = 'division'",
        season_id,
        season.organization_id
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .collect();
    for (st, div) in assignments {
        if !current.contains_key(st) {
            return Err(Error::UnknownSeasonTeam(*st));
        }
        if let Some(d) = div
            && !div_ids.contains(d)
        {
            return Err(Error::DivisionMismatch { kind: "division", id: *d });
        }
    }
    let mut final_by_team: Vec<(Uuid, Option<Uuid>)> = vec![];
    for (st, div) in assignments {
        final_by_team.retain(|(x, _)| x != st);
        final_by_team.push((*st, *div));
    }
    let changes: Vec<(Uuid, Option<Uuid>)> = final_by_team.into_iter().filter(|(id, to)| current[id] != *to).collect();
    let touched: Vec<Uuid> = changes.iter().flat_map(|(id, to)| [current[id], *to]).flatten().collect();
    if !touched.is_empty() {
        let with_weeks = sqlx::query_scalar!("select exists (select 1 from weeks where division_id = any($1))", &touched)
            .fetch_one(&mut *tx)
            .await?;
        if with_weeks == Some(true) {
            return Err(Error::ScheduleExists);
        }
    }
    let placed: Vec<Uuid> = changes.iter().filter(|(_, to)| to.is_some()).map(|(id, _)| *id).collect();
    if !placed.is_empty() {
        let sizes: HashMap<Uuid, i64> = sqlx::query!(
            r#"select season_team_id, count(*) as "n!" from roster_entries
               where season_team_id = any($1) and left_at is null group by season_team_id"#,
            &placed
        )
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .map(|r| (r.season_team_id, r.n))
        .collect();
        for id in &placed {
            let size = sizes.get(id).copied().unwrap_or(0);
            if !meets_roster_minimum(size) {
                return Err(Error::RosterTooSmall { season_team_id: *id, size });
            }
        }
    }
    let unplaced = changes.len() - placed.len();
    for (id, to) in changes {
        sqlx::query!("update season_teams set division_id = $2 where id = $1", id, to).execute(&mut *tx).await?;
    }
    Ok((placed.len(), unplaced))
}
