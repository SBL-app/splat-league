//! Reprise des joueurs de l'ancienne plateforme (table `player` : pseudo et équipe, sans compte Discord), après la
//! bascule. S'appuie sur `legacy_ids`, rempli par `etl import` : ni fichier de décisions, ni correspondance.
//!
//! L'ancien joueur n'a pas de saison : il est rattaché à celles où **son ancienne équipe** a joué ou s'est inscrite. Une
//! équipe qui a joué deux saisons sous le même identifiant voit donc son roster copié dans les deux (règle de #52).

use anyhow::{Result, bail};
use serde::Serialize;
use sqlx::{PgConnection, PgPool, Row};

use crate::legacy::read::begin_read_only;

pub struct LegacyPlayer {
    pub id: i64,
    pub name: String,
    pub team_id: Option<i64>,
    pub is_captain: bool,
    /// Anciennes saisons de son équipe.
    pub seasons: Vec<i64>,
}

/// Comptes seulement : aucun nom sur la sortie standard.
#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub struct PlayerCounts {
    pub joueurs_lus: usize,
    pub joueurs_repris: usize,
    /// Dont l'équipe a joué plusieurs saisons : saison exacte inconnue.
    pub joueurs_sur_plusieurs_saisons: usize,
    pub joueurs_sans_pseudo: usize,
    /// Sans équipe, équipe exclue de la reprise, ou équipe sans saison.
    pub joueurs_sans_equipe_ou_saison: usize,
    pub lignes_ecrites: usize,
}

pub async fn read_players(conn: &mut PgConnection) -> Result<Vec<LegacyPlayer>> {
    begin_read_only(conn).await?;
    let players = read(conn).await;
    sqlx::query("ROLLBACK").execute(conn).await?;
    players
}

async fn read(conn: &mut PgConnection) -> Result<Vec<LegacyPlayer>> {
    let rows = sqlx::query(
        "SELECT p.id::bigint, p.name, p.team_id::bigint, COALESCE(t.captain_id = p.id, false) AS is_captain,
                ARRAY(SELECT d.season_id::bigint FROM game g JOIN division d ON d.id = g.division_id
                      WHERE p.team_id IN (g.team1_id, g.team2_id) AND d.season_id IS NOT NULL
                      UNION SELECT r.season_id::bigint FROM registration r WHERE r.team_id = p.team_id) AS seasons
         FROM player p LEFT JOIN team t ON t.id = p.team_id ORDER BY p.id",
    )
    .fetch_all(conn)
    .await?;
    rows.iter()
        .map(|r| {
            Ok(LegacyPlayer {
                id: r.try_get("id")?,
                name: r.try_get("name")?,
                team_id: r.try_get("team_id")?,
                is_captain: r.try_get("is_captain")?,
                seasons: r.try_get("seasons")?,
            })
        })
        .collect()
}

/// Écrit les joueurs en une transaction ; `write = false` : tout est joué puis annulé, seuls les comptes restent.
pub async fn import_players(db: &PgPool, players: &[LegacyPlayer], guild_id: &str, write: bool) -> Result<PlayerCounts> {
    let mut tx = db.begin().await?;
    let Some(org) = sqlx::query_scalar!("select id from organizations where discord_guild_id = $1 for update", guild_id)
        .fetch_optional(&mut *tx)
        .await?
    else {
        bail!("ORGANIZATION_NOT_FOUND");
    };
    if sqlx::query_scalar!(r#"select exists (select 1 from legacy_roster where organization_id = $1) as "e!""#, org)
        .fetch_one(&mut *tx)
        .await?
    {
        bail!("PLAYERS_ALREADY_IMPORTED");
    }
    let mut c = PlayerCounts { joueurs_lus: players.len(), ..Default::default() };
    for p in players {
        let name = p.name.trim();
        if name.is_empty() {
            c.joueurs_sans_pseudo += 1;
            continue;
        }
        let seasons = p.seasons.iter().map(|s| i32::try_from(*s)).collect::<Result<Vec<_>, _>>()?;
        let n = sqlx::query!(
            "insert into legacy_roster (organization_id, season_team_id, legacy_player_id, name, is_captain)
             select $1, st.id, $2, $3, $4 from season_teams st
             join legacy_ids t on t.organization_id = $1 and t.entity = 'team' and t.new_id = st.team_id
             join legacy_ids s on s.organization_id = $1 and s.entity = 'season' and s.new_id = st.season_id
             where t.legacy_id = $5 and s.legacy_id = any($6)",
            org,
            i32::try_from(p.id)?,
            name,
            p.is_captain,
            p.team_id.map(i32::try_from).transpose()?,
            &seasons
        )
        .execute(&mut *tx)
        .await?
        .rows_affected() as usize;
        c.lignes_ecrites += n;
        match n {
            0 => c.joueurs_sans_equipe_ou_saison += 1,
            _ => c.joueurs_repris += 1,
        }
        c.joueurs_sur_plusieurs_saisons += usize::from(n > 1);
    }
    if write {
        tx.commit().await?
    } else {
        tx.rollback().await?
    }
    Ok(c)
}
