//! Joueurs et pseudo en jeu daté (SPEC §4).

use jiff::Timestamp;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::{Db, Error, Result, Ts, ts};

/// Pseudo en jeu `nom#1234` : espaces de bord retirés, 1 à 10 caractères hors `#`, `#`, 4 chiffres.
pub fn normalize_in_game_name(raw: &str) -> Option<String> {
    let name = raw.trim();
    let (nom, tag) = name.split_once('#')?;
    let nom_ok = (1..=10).contains(&nom.chars().count());
    let tag_ok = tag.len() == 4 && tag.bytes().all(|b| b.is_ascii_digit());
    (nom_ok && tag_ok).then(|| name.to_string())
}

/// Pseudo valable à la date `at` = ligne au `valid_from` le plus récent ≤ `at`.
pub async fn current_in_game_name(conn: &mut PgConnection, user_id: Uuid, at: Timestamp) -> Result<Option<String>> {
    Ok(sqlx::query_scalar!(
        "select name from in_game_names where user_id = $1 and valid_from <= $2
         order by valid_from desc, created_at desc limit 1",
        user_id,
        ts(at) as _
    )
    .fetch_optional(conn)
    .await?)
}

/// Déclare (ou change) le pseudo en jeu ; identique au courant → aucune écriture. Renvoie `true` si changé.
pub async fn declare_in_game_name(db: &Db, user_id: Uuid, name: &str, now: Timestamp) -> Result<bool> {
    let name = normalize_in_game_name(name).ok_or_else(|| Error::InvalidInGameName(name.into()))?;
    let mut tx = db.begin().await?;
    let exists = sqlx::query_scalar!("select exists (select 1 from users where id = $1)", user_id).fetch_one(&mut *tx).await?;
    if exists != Some(true) {
        return Err(Error::PlayerNotFound);
    }
    if current_in_game_name(&mut tx, user_id, now).await?.as_deref() == Some(name.as_str()) {
        return Ok(false);
    }
    sqlx::query!("insert into in_game_names (user_id, name, valid_from) values ($1, $2, $3)", user_id, name, ts(now) as _)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(true)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NameEntry {
    pub name: String,
    pub valid_from: Ts,
}

/// Historique du plus récent au plus ancien.
pub async fn in_game_name_history(db: &Db, user_id: Uuid) -> Result<Vec<NameEntry>> {
    Ok(sqlx::query_as!(
        NameEntry,
        r#"select name, valid_from as "valid_from: _" from in_game_names where user_id = $1
           order by valid_from desc, created_at desc"#,
        user_id
    )
    .fetch_all(db)
    .await?)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerProfile {
    pub discord_username: String,
    pub in_game_name: Option<String>,
    pub history: Vec<NameEntry>,
}

pub async fn player_profile(db: &Db, user_id: Uuid) -> Result<PlayerProfile> {
    let discord_username = sqlx::query_scalar!("select discord_username from users where id = $1", user_id)
        .fetch_optional(db)
        .await?
        .ok_or(Error::PlayerNotFound)?;
    let history = in_game_name_history(db, user_id).await?;
    Ok(PlayerProfile { discord_username, in_game_name: history.first().map(|h| h.name.clone()), history })
}

/// Utilisateur par id Discord (le bot identifie ainsi l'auteur d'une commande).
pub async fn user_id_by_discord_id(db: &Db, discord_id: &str) -> Result<Option<Uuid>> {
    Ok(sqlx::query_scalar!("select id from users where discord_id = $1", discord_id).fetch_optional(db).await?)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerHit {
    pub user_id: Uuid,
    pub discord_username: String,
    pub in_game_name: Option<String>,
}

/// Recherche par nom Discord ou pseudo en jeu courant (sous-chaîne, casse ignorée) ; requête vide → aucun résultat.
/// Même limite v1 que `admin::search_users` : toute la table `users`.
pub async fn search_players(db: &Db, query: &str, now: Timestamp, limit: i64) -> Result<Vec<PlayerHit>> {
    let query = query.trim();
    if query.is_empty() {
        return Ok(vec![]);
    }
    Ok(sqlx::query_as!(
        PlayerHit,
        r#"select u.id as user_id, u.discord_username, n.name as "in_game_name?" from users u
           left join lateral (select name from in_game_names where user_id = u.id and valid_from <= $2
                              order by valid_from desc, created_at desc limit 1) n on true
           where u.discord_username ilike $1 or n.name ilike $1
           order by u.discord_username limit $3"#,
        crate::admin::like_pattern(query),
        ts(now) as _,
        limit
    )
    .fetch_all(db)
    .await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalisation() {
        assert_eq!(normalize_in_game_name("Inkling#1234").as_deref(), Some("Inkling#1234"));
        assert_eq!(normalize_in_game_name("  Ink#0001 \n").as_deref(), Some("Ink#0001"));
        assert!(normalize_in_game_name("abcdefghij#1234").is_some());
        assert!(normalize_in_game_name("Ééééééééé#1234").is_some());
        for raw in ["Ink1234", "Ink#123", "Ink#12345", "abcdefghijk#1234", "#1234", "", "   ", "I#nk#1234", "Ink#12a4"] {
            assert_eq!(normalize_in_game_name(raw), None, "{raw:?}");
        }
    }
}
