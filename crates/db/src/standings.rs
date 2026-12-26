//! Classement, organisation et utilisateurs vus par le site et le bot.

use splat_core::playoffs::PlayoffOutcome;
use splat_core::standings::{PlayedMatch, StandingRow, compute_standings};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::match_scores::{division_matches, scores};
use crate::playoffs::bracket_state_on;
use crate::{Db, DivisionKind, MatchKind, Organization, Result, SeasonKind, SeasonStatus, SqlDate, Ts};

#[derive(Debug, Clone)]
pub struct DivisionHead {
    pub id: Uuid,
    pub kind: DivisionKind,
    pub name: String,
    pub rank: i32,
    pub season_id: Uuid,
    pub season_name: String,
    pub season_kind: SeasonKind,
    pub season_status: SeasonStatus,
}

/// Ce que le calcul de SPEC §10 ne connaît pas, dans un classement repris tel quel. Les forfaits ne sont pas dans `losses`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HistoricalLine {
    pub draws: i32,
    pub forfeits: i32,
}

#[derive(Debug, Clone)]
pub struct StandingLine {
    pub row: StandingRow<Uuid>,
    pub team_name: String,
    /// Équipe (permanente) ; `row.team_id` est l'inscription de la saison.
    pub team_id: Uuid,
    /// Classement publié par la plateforme d'origine (saisons passées) ; `None` s'il est calculé.
    pub historical: Option<HistoricalLine>,
}

#[derive(Debug, Clone)]
pub struct DivisionStandings {
    pub division: DivisionHead,
    pub rows: Vec<StandingLine>,
    /// Parcours en playoffs de chaque ligne, une fois les playoffs commencés ; vide sinon. Les rangs sont alors ceux des
    /// playoffs, les autres colonnes restent celles de la phase régulière.
    pub outcomes: Vec<PlayoffOutcome>,
}

pub async fn division_head(db: &Db, division_id: Uuid) -> Result<Option<DivisionHead>> {
    division_head_on(&mut *db.acquire().await?, division_id).await
}

async fn division_head_on(conn: &mut PgConnection, division_id: Uuid) -> Result<Option<DivisionHead>> {
    Ok(sqlx::query_as!(
        DivisionHead,
        r#"select d.id, d.kind as "kind: _", d.name, d.rank, s.id as season_id, s.name as season_name,
                  s.kind as "season_kind: _", s.status as "season_status: _"
           from divisions d join seasons s on s.id = d.season_id where d.id = $1"#,
        division_id
    )
    .fetch_optional(conn)
    .await?)
}

/// Classement publié d'une saison passée, dans l'ordre ; vide si la division n'en a pas pour toutes ses équipes.
async fn historical_rows(conn: &mut PgConnection, division_id: Uuid) -> Result<Vec<StandingLine>> {
    let rows = sqlx::query!(
        "select h.season_team_id, h.rank, h.played, h.wins, h.draws, h.losses, h.forfeits, h.points, h.games_won, h.games_lost,
                st.team_id, t.name
         from historical_standings h join season_teams st on st.id = h.season_team_id
         join teams t on t.id = st.team_id
         where st.division_id = $1 and not exists (
             select 1 from season_teams x where x.division_id = $1
             and not exists (select 1 from historical_standings y where y.season_team_id = x.id))
         order by h.rank, t.name",
        division_id
    )
    .fetch_all(conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| StandingLine {
            row: StandingRow {
                team_id: r.season_team_id,
                played: r.played,
                wins: r.wins,
                losses: r.losses,
                points: r.points,
                games_won: r.games_won,
                games_lost: r.games_lost,
                game_diff: r.games_won - r.games_lost,
                rank: r.rank as usize,
                tied_needs_staff: false,
            },
            team_name: r.name,
            team_id: r.team_id,
            historical: Some(HistoricalLine { draws: r.draws, forfeits: r.forfeits }),
        })
        .collect())
}

/// Classement d'une division, `None` si elle n'existe pas : celui des playoffs une fois commencés, sinon celui de la phase
/// régulière (SPEC §10).
pub async fn division_standings(db: &Db, division_id: Uuid) -> Result<Option<DivisionStandings>> {
    final_standings_on(&mut *db.acquire().await?, division_id).await
}

/// Classement de la phase régulière seule.
pub async fn regular_standings(db: &Db, division_id: Uuid) -> Result<Option<DivisionStandings>> {
    division_standings_on(&mut *db.acquire().await?, division_id).await
}

pub(crate) async fn final_standings_on(conn: &mut PgConnection, division_id: Uuid) -> Result<Option<DivisionStandings>> {
    let Some(mut st) = division_standings_on(&mut *conn, division_id).await? else { return Ok(None) };
    let Some(state) = bracket_state_on(conn, division_id).await?.filter(|s| s.started()) else { return Ok(Some(st)) };
    // Un tournoi n'a pas de phase régulière : ses têtes de série départagent les équipes éliminées au même tour.
    let regular: Vec<_> = if st.division.season_kind == SeasonKind::Tournament {
        state.seeds.iter().copied().zip(1..).collect()
    } else {
        st.rows.iter().map(|l| (l.row.team_id, l.row.rank)).collect()
    };
    for (id, rank, outcome) in state.bracket.ranking(&regular, &state.seeds, &state.played) {
        let i = st.rows.iter().position(|l| l.row.team_id == id).expect("équipe du classement");
        let mut line = st.rows.remove(i);
        line.row.rank = rank;
        line.row.tied_needs_staff &= outcome == PlayoffOutcome::NotQualified;
        st.rows.push(line);
        st.outcomes.push(outcome);
    }
    Ok(Some(st))
}

/// Classement de la phase régulière (départage compris ; playoffs et pré-saison exclus), sur une connexion donnée. Dans un
/// tournoi : bilan de tous ses matchs.
pub(crate) async fn division_standings_on(conn: &mut PgConnection, division_id: Uuid) -> Result<Option<DivisionStandings>> {
    let Some(division) = division_head_on(conn, division_id).await? else { return Ok(None) };
    let rows = historical_rows(conn, division_id).await?;
    if !rows.is_empty() {
        return Ok(Some(DivisionStandings { division, rows, outcomes: vec![] }));
    }
    let members = sqlx::query!(
        "select st.id, st.team_id, t.name from season_teams st join teams t on t.id = st.team_id where st.division_id = $1",
        division_id
    )
    .fetch_all(&mut *conn)
    .await?;
    let tournament = division.season_kind == SeasonKind::Tournament;
    let counted: Vec<_> = division_matches(&mut *conn, division_id)
        .await?
        .into_iter()
        .filter(|m| tournament || matches!(m.kind, MatchKind::Regular | MatchKind::Tiebreak))
        .filter(|m| m.is_concluded())
        .collect();
    let by_id = scores(conn, &counted).await?;
    let played: Vec<_> = counted
        .iter()
        .map(|m| PlayedMatch {
            kind: if tournament { MatchKind::Regular } else { m.kind }.to_core(),
            team_a: m.team_a_id,
            team_b: m.team_b_id,
            score_a: by_id[&m.id].a,
            score_b: by_id[&m.id].b,
        })
        .collect();
    let ids: Vec<Uuid> = members.iter().map(|t| t.id).collect();
    let rows = compute_standings(&ids, &played).map_err(|e| crate::Error::Import(e.to_string()))?;
    let member = |id: Uuid| members.iter().find(|t| t.id == id);
    Ok(Some(DivisionStandings {
        division,
        outcomes: vec![],
        rows: rows
            .into_iter()
            .map(|row| {
                let m = member(row.team_id);
                StandingLine {
                    team_name: m.map(|t| t.name.clone()).unwrap_or_default(),
                    team_id: m.map(|t| t.team_id).unwrap_or_default(),
                    row,
                    historical: None,
                }
            })
            .collect(),
    }))
}

#[derive(Debug, Clone)]
pub struct DivisionLink {
    pub id: Uuid,
    pub name: String,
    pub rank: i32,
}

#[derive(Debug, Clone)]
pub struct SeasonWithDivisions {
    pub id: Uuid,
    pub name: String,
    pub kind: SeasonKind,
    pub status: SeasonStatus,
    pub first_monday: SqlDate,
    /// Tournoi seulement.
    pub starts_at: Option<Ts>,
    pub divisions: Vec<DivisionLink>,
}

/// Saisons de l'organisation (plus récente d'abord) avec leurs divisions triées par rang.
pub async fn list_seasons_with_divisions(db: &Db, organization_id: Uuid) -> Result<Vec<SeasonWithDivisions>> {
    let seasons = sqlx::query!(
        r#"select id, name, kind as "kind: SeasonKind", status as "status: SeasonStatus", first_monday as "first_monday: SqlDate",
                  starts_at as "starts_at: Ts"
           from seasons where organization_id = $1 order by first_monday desc"#,
        organization_id
    )
    .fetch_all(db)
    .await?;
    let ids: Vec<Uuid> = seasons.iter().map(|s| s.id).collect();
    let divisions = sqlx::query!(
        "select id, season_id, name, rank from divisions where season_id = any($1) and kind = 'division' order by rank",
        &ids
    )
    .fetch_all(db)
    .await?;
    Ok(seasons
        .into_iter()
        .map(|s| SeasonWithDivisions {
            divisions: divisions
                .iter()
                .filter(|d| d.season_id == s.id)
                .map(|d| DivisionLink { id: d.id, name: d.name.clone(), rank: d.rank })
                .collect(),
            id: s.id,
            name: s.name,
            kind: s.kind,
            status: s.status,
            first_monday: s.first_monday,
            starts_at: s.starts_at,
        })
        .collect())
}

/// Crée ou met à jour (pseudo Discord) l'utilisateur identifié par son id Discord. Renvoie son id.
pub async fn upsert_discord_user(db: &Db, discord_id: &str, discord_username: &str) -> Result<Uuid> {
    Ok(sqlx::query_scalar!(
        "insert into users (discord_id, discord_username) values ($1, $2)
         on conflict (discord_id) do update set discord_username = excluded.discord_username returning id",
        discord_id,
        discord_username
    )
    .fetch_one(db)
    .await?)
}

pub async fn organization_by_guild_id(db: &Db, guild_id: &str) -> Result<Option<Organization>> {
    Ok(sqlx::query_as!(
        Organization,
        r#"select id, discord_guild_id, name, timezone, pickban_timeout_sec, admin_role_id, staff_role_id,
                  staff_channel_id, import_required, created_at as "created_at: _"
           from organizations where discord_guild_id = $1"#,
        guild_id
    )
    .fetch_optional(db)
    .await?)
}

#[derive(Debug, Clone)]
pub struct UserSummary {
    pub id: Uuid,
    pub discord_username: String,
}

pub async fn user_by_id(db: &Db, id: Uuid) -> Result<Option<UserSummary>> {
    Ok(sqlx::query_as!(UserSummary, "select id, discord_username from users where id = $1", id).fetch_optional(db).await?)
}
