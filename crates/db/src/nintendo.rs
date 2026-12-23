//! Liaison du compte Nintendo (v2, SPEC §13).
//!
//! Trace du consentement : `nintendo_links.created_at` est l'horodatage du consentement explicite du joueur. Il est posé
//! à la liaison et remis à jour à chaque nouvelle liaison ; le déliage supprime la ligne, donc la trace avec le jeton
//! (ADR 0003).

use sqlx::{PgConnection, PgExecutor};
use uuid::Uuid;

use crate::bot_events::enqueue_bot_event;
use crate::crypto::encrypt_token;
use crate::teams::lock_season_teams;
use crate::{Db, Result};

/// Liaison (consentement recueilli par l'appelant, horodaté dans `created_at`) : le `session_token` est chiffré avant
/// stockage.
pub async fn link_nintendo(db: &Db, key: &[u8], user_id: Uuid, session_token: &str) -> Result<()> {
    let sealed = encrypt_token(key, session_token)?;
    sqlx::query!(
        "insert into nintendo_links (user_id, session_token) values ($1, $2)
         on conflict (user_id) do update set session_token = excluded.session_token, created_at = now()",
        user_id,
        sealed
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Déliage : suppression immédiate du jeton. Renvoie les équipes du joueur, saisons en inscription (pré-saison comprise) ou en
/// cours, qui n'ont plus aucun joueur lié (alerte capitaine + staff par [`enqueue_teams_without_link`] si l'import est obligatoire, sans blocage).
/// Un second déliage (rien à supprimer) n'alerte pas de nouveau.
pub async fn unlink_nintendo(db: &Db, user_id: Uuid) -> Result<Vec<Uuid>> {
    let mut tx = db.begin().await?;
    let mine = sqlx::query_scalar!(
        "select re.season_team_id from roster_entries re join seasons s on s.id = re.season_id
         where re.user_id = $1 and re.left_at is null and s.status in ('registration', 'running')",
        user_id
    )
    .fetch_all(&mut *tx)
    .await?;
    // Verrou des équipes (même ordre d'id que `decide_move` et `depart`) : sérialise le déliage avec un départ
    // concurrent, qui sinon croirait chacun que l'autre garde un joueur lié, et aucune alerte ne partirait.
    lock_season_teams(&mut tx, &mine).await?;
    let deleted = sqlx::query!("delete from nintendo_links where user_id = $1", user_id).execute(&mut *tx).await?;
    if deleted.rows_affected() > 0 {
        enqueue_teams_without_link(&mut tx, &mine).await?;
    }
    let teams = teams_without_link(&mut *tx, &mine).await?;
    tx.commit().await?;
    Ok(teams)
}

/// Le joueur a-t-il lié son compte Nintendo ?
pub(crate) async fn is_linked(conn: &mut PgConnection, user_id: Uuid) -> Result<bool> {
    Ok(sqlx::query_scalar!("select exists (select 1 from nintendo_links where user_id = $1)", user_id).fetch_one(conn).await?
        == Some(true))
}

/// Parmi ces équipes de saison, celles dont aucun joueur actif du roster n'est lié (à appeler aussi après un départ).
pub async fn teams_without_link<'e>(ex: impl PgExecutor<'e>, season_team_ids: &[Uuid]) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar!(
        "select re.season_team_id from roster_entries re left join nintendo_links nl on nl.user_id = re.user_id
         where re.season_team_id = any($1) and re.left_at is null
         group by re.season_team_id having count(nl.user_id) = 0",
        season_team_ids
    )
    .fetch_all(ex)
    .await?)
}

/// Enfile `team.no_nintendo_link` (capitaines + staff) pour chacune de ces équipes qui n'a plus aucun joueur lié, si
/// son organisation impose l'import (sinon une équipe sans joueur lié est normale) ; renvoie les équipes alertées.
/// À appeler dans la transaction de la décision qui a fait perdre son dernier joueur lié à l'équipe (déliage, départ
/// d'un joueur lié), une seule fois par décision : c'est la garde d'idempotence.
pub async fn enqueue_teams_without_link(conn: &mut PgConnection, season_team_ids: &[Uuid]) -> Result<Vec<Uuid>> {
    let unlinked = teams_without_link(&mut *conn, season_team_ids).await?;
    let teams = sqlx::query!(
        "select st.id, st.organization_id from season_teams st join organizations o on o.id = st.organization_id
         where st.id = any($1) and o.import_required order by st.id",
        &unlinked
    )
    .fetch_all(&mut *conn)
    .await?;
    for t in &teams {
        let payload = serde_json::json!({ "season_team_id": t.id });
        enqueue_bot_event(conn, t.organization_id, "team.no_nintendo_link", &payload).await?;
    }
    Ok(teams.into_iter().map(|t| t.id).collect())
}

/// Roster actif d'une équipe de saison, avec l'état de liaison de chaque joueur.
pub async fn season_team_links(db: &Db, season_team_id: Uuid) -> Result<Vec<(Uuid, bool)>> {
    Ok(sqlx::query!(
        r#"select re.user_id, (nl.user_id is not null) as "linked!" from roster_entries re
           left join nintendo_links nl on nl.user_id = re.user_id where re.season_team_id = $1 and re.left_at is null"#,
        season_team_id
    )
    .fetch_all(db)
    .await?
    .into_iter()
    .map(|r| (r.user_id, r.linked))
    .collect())
}

/// Import obligatoire : l'inscription d'une équipe à la saison exige au moins un joueur lié. `false` = refus.
/// Prend une connexion pour s'appeler aussi dans une transaction en cours (`&mut *tx`), sur un roster pas encore validé.
pub async fn check_import_requirement(conn: &mut PgConnection, season_team_id: Uuid) -> Result<bool> {
    let required = sqlx::query_scalar!(
        "select o.import_required from season_teams st join organizations o on o.id = st.organization_id where st.id = $1",
        season_team_id
    )
    .fetch_optional(&mut *conn)
    .await?
    .unwrap_or(false);
    Ok(!required || teams_without_link(&mut *conn, &[season_team_id]).await?.is_empty())
}
