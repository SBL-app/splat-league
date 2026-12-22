//! Statistiques (v2) : par équipe, division/saison et joueur.
//!
//! Manches comptées : matchs validés de tout type (forfaits exclus, aucune manche jouée), manche 0 incluse.

use std::collections::BTreeMap;

use uuid::Uuid;

use crate::{Db, Result};

/// Phase d'un match : la saison régulière inclut les matchs de départage, jamais ceux de pré-saison.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Regular,
    Playoff,
    Preseason,
}

/// Périmètre : organisation, saison (absente = cumul toutes saisons), phase (absente = toutes les phases,
/// pré-saison comprise).
#[derive(Debug, Clone, Copy)]
pub struct StatsScope {
    pub organization_id: Uuid,
    pub season_id: Option<Uuid>,
    pub phase: Option<Phase>,
}

impl StatsScope {
    fn kinds(&self) -> Option<Vec<String>> {
        self.phase.map(|p| match p {
            Phase::Regular => vec!["regular".into(), "tiebreak".into()],
            Phase::Playoff => vec!["playoff".into()],
            Phase::Preseason => vec!["preseason".into()],
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WinRate {
    pub played: i64,
    pub won: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keyed {
    pub key: String,
    pub rate: WinRate,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageCount {
    pub stage: String,
    pub count: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamStats {
    pub overall: WinRate,
    pub by_mode: Vec<Keyed>,
    pub by_stage: Vec<Keyed>,
    /// Cartes choisies (hors tirage au hasard après délai) et bannies (hors « pas de ban »).
    pub picks: Vec<StageCount>,
    pub bans: Vec<StageCount>,
}

fn sum(rates: &[Keyed]) -> WinRate {
    rates.iter().fold(WinRate::default(), |acc, r| WinRate { played: acc.played + r.rate.played, won: acc.won + r.rate.won })
}

/// Stats d'une équipe (toutes ses inscriptions de saison), sur le périmètre donné.
pub async fn team_stats(db: &Db, s: StatsScope, team_id: Uuid) -> Result<TeamStats> {
    let kinds = s.kinds();
    let games = sqlx::query!(
        r#"select g.mode, g.stage,
                  count(*) filter (where g.winner = case when m.team_a_id = st.id then 'A' else 'B' end) as "won!"
           from games g join matches m on m.id = g.match_id join divisions d on d.id = m.division_id
           join season_teams st on st.team_id = $4 and (st.id = m.team_a_id or st.id = m.team_b_id)
           where m.organization_id = $1 and m.status = 'validated' and match_visible(m) and ($2::uuid is null or d.season_id = $2)
             and ($3::text[] is null or m.kind::text = any($3))
           group by g.match_id, g.number, g.mode, g.stage"#,
        s.organization_id,
        s.season_id,
        kinds.as_deref(),
        team_id
    )
    .fetch_all(db)
    .await?;
    let tally = |key: fn(&(String, String, i64)) -> &String| {
        let mut by: BTreeMap<String, WinRate> = BTreeMap::new();
        for g in games.iter().map(|g| (g.mode.clone(), g.stage.clone(), g.won)) {
            let e = by.entry(key(&g).clone()).or_default();
            e.played += 1;
            e.won += g.2;
        }
        sorted(by)
    };
    let by_mode = tally(|g| &g.0);
    let by_stage = tally(|g| &g.1);

    let choices = sqlx::query!(
        r#"select pa.kind::text as "kind!", pa.stage as "stage!", count(*) as "count!"
           from pickban_actions pa join matches m on m.id = pa.match_id join divisions d on d.id = m.division_id
           join season_teams st on st.team_id = $4 and (st.id = m.team_a_id or st.id = m.team_b_id)
           where m.organization_id = $1 and m.status = 'validated' and match_visible(m) and ($2::uuid is null or d.season_id = $2)
             and ($3::text[] is null or m.kind::text = any($3))
             and not pa.timed_out and pa.stage is not null
             and pa.side = case when m.team_a_id = st.id then 'A' else 'B' end
           group by pa.kind, pa.stage order by count(*) desc, pa.stage"#,
        s.organization_id,
        s.season_id,
        kinds.as_deref(),
        team_id
    )
    .fetch_all(db)
    .await?;
    let of = |kind: &str| -> Vec<StageCount> {
        choices.iter().filter(|c| c.kind == kind).map(|c| StageCount { stage: c.stage.clone(), count: c.count }).collect()
    };
    Ok(TeamStats { overall: sum(&by_mode), by_mode, by_stage, picks: of("pick"), bans: of("ban") })
}

/// Tri : manches jouées décroissantes, puis clé.
fn sorted(by: BTreeMap<String, WinRate>) -> Vec<Keyed> {
    let mut v: Vec<Keyed> = by.into_iter().map(|(key, rate)| Keyed { key, rate }).collect();
    v.sort_by(|a, b| b.rate.played.cmp(&a.rate.played).then_with(|| a.key.cmp(&b.key)));
    v
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageMeta {
    pub stage: String,
    pub played: i64,
    pub picked: i64,
    pub banned: i64,
}

/// Méta d'une division (ou d'une saison si `division_id` est absent) : par carte, manches jouées, choix et bans ;
/// tri par manches jouées décroissantes.
pub async fn division_stats(db: &Db, s: StatsScope, division_id: Option<Uuid>) -> Result<Vec<StageMeta>> {
    let kinds = s.kinds();
    let rows = sqlx::query!(
        r#"with scoped as (
             select m.id from matches m join divisions d on d.id = m.division_id
             where m.organization_id = $1 and m.status = 'validated' and match_visible(m) and ($2::uuid is null or d.season_id = $2)
               and ($3::text[] is null or m.kind::text = any($3)) and ($4::uuid is null or m.division_id = $4)
           ), counts as (
             select g.stage, 'played' as what from games g join scoped on scoped.id = g.match_id
             union all
             select pa.stage, pa.kind::text from pickban_actions pa join scoped on scoped.id = pa.match_id
             where not pa.timed_out and pa.stage is not null
           )
           select stage as "stage!",
                  count(*) filter (where what = 'played') as "played!",
                  count(*) filter (where what = 'pick') as "picked!",
                  count(*) filter (where what = 'ban') as "banned!"
           from counts group by stage order by 2 desc, 1"#,
        s.organization_id,
        s.season_id,
        kinds.as_deref(),
        division_id
    )
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(|r| StageMeta { stage: r.stage, played: r.played, picked: r.picked, banned: r.banned }).collect())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerStats {
    pub overall: WinRate,
    pub by_mode: Vec<Keyed>,
    pub by_stage: Vec<Keyed>,
    /// Base de calcul, sur les manches de ses équipes pendant son appartenance au roster :
    /// « basé sur `known_games` manches sur `team_games` ». `known_games` = 0 : aucun match importé.
    pub known_games: i64,
    pub team_games: i64,
}

/// Stats d'un joueur : uniquement les manches à composition connue (import SplatNet 3).
pub async fn player_stats(db: &Db, s: StatsScope, user_id: Uuid) -> Result<PlayerStats> {
    let kinds = s.kinds();
    let games = sqlx::query!(
        r#"select g.mode, g.stage, (g.winner = gp.side) as "won!"
           from game_players gp join games g on g.match_id = gp.match_id and g.number = gp.game_number
           join matches m on m.id = g.match_id join divisions d on d.id = m.division_id
           where m.organization_id = $1 and m.status = 'validated' and match_visible(m) and ($2::uuid is null or d.season_id = $2)
             and ($3::text[] is null or m.kind::text = any($3)) and gp.user_id = $4"#,
        s.organization_id,
        s.season_id,
        kinds.as_deref(),
        user_id
    )
    .fetch_all(db)
    .await?;
    let tally = |stage: bool| {
        let mut by: BTreeMap<String, WinRate> = BTreeMap::new();
        for g in &games {
            let e = by.entry(if stage { g.stage.clone() } else { g.mode.clone() }).or_default();
            e.played += 1;
            e.won += g.won as i64;
        }
        sorted(by)
    };
    let (by_mode, by_stage) = (tally(false), tally(true));
    // ponytail: appartenance datée par l'heure prévue du match ; un match validé sans heure sort de la base.
    let base = sqlx::query!(
        r#"select count(*) as "team_games!",
                  count(*) filter (where exists (select 1 from game_players gp where gp.match_id = g.match_id
                    and gp.game_number = g.number
                    and gp.side = case when m.team_a_id = re.season_team_id then 'A' else 'B' end)) as "known_games!"
           from games g join matches m on m.id = g.match_id join divisions d on d.id = m.division_id
           join roster_entries re on re.user_id = $4 and (re.season_team_id = m.team_a_id or re.season_team_id = m.team_b_id)
             and m.scheduled_at >= re.joined_at and (re.left_at is null or m.scheduled_at < re.left_at)
           where m.organization_id = $1 and m.status = 'validated' and match_visible(m) and ($2::uuid is null or d.season_id = $2)
             and ($3::text[] is null or m.kind::text = any($3))"#,
        s.organization_id,
        s.season_id,
        kinds.as_deref(),
        user_id
    )
    .fetch_one(db)
    .await?;
    Ok(PlayerStats { overall: sum(&by_mode), by_mode, by_stage, known_games: base.known_games, team_games: base.team_games })
}
