//! Rattachement d'un joueur de l'ancienne plateforme (`legacy_roster`) à un compte : demande du joueur, décision du staff.
//!
//! Aucun rapprochement automatique : l'ancienne base n'a qu'un pseudo. Le rôle staff est contrôlé par l'appelant.

use uuid::Uuid;

use crate::{Db, Error, LegacyClaimStatus, Result, Ts};

/// Demandes en attente par compte : évite qu'un compte remplisse la file du staff.
pub const MAX_PENDING: i64 = 5;

/// « C'était moi ». Une demande déjà faite est laissée telle quelle, même refusée.
pub async fn claim(db: &Db, organization_id: Uuid, legacy_player_id: i32, user_id: Uuid) -> Result<()> {
    let mut tx = db.begin().await?;
    // Sérialise les demandes d'un même compte (limite ci-dessous).
    sqlx::query!("select id from users where id = $1 for no key update", user_id).fetch_optional(&mut *tx).await?;
    let s = sqlx::query!(
        r#"select exists (select 1 from legacy_roster where organization_id = $1 and legacy_player_id = $2) as "known!",
                  exists (select 1 from legacy_claims where organization_id = $1 and legacy_player_id = $2 and status = 'approved') as "linked!",
                  exists (select 1 from legacy_claims where organization_id = $1 and legacy_player_id = $2 and user_id = $3) as "mine!",
                  (select count(*) from legacy_claims where organization_id = $1 and user_id = $3 and status = 'pending') as "pending!""#,
        organization_id,
        legacy_player_id,
        user_id
    )
    .fetch_one(&mut *tx)
    .await?;
    if !s.known {
        return Err(Error::LegacyPlayerNotFound);
    }
    if s.mine {
        return Ok(());
    }
    if s.linked {
        return Err(Error::LegacyPlayerLinked);
    }
    if s.pending >= MAX_PENDING {
        return Err(Error::LegacyClaimLimit);
    }
    sqlx::query!(
        "insert into legacy_claims (organization_id, legacy_player_id, user_id) values ($1, $2, $3)",
        organization_id,
        legacy_player_id,
        user_id
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

#[derive(Debug, Clone)]
pub struct Suggestion {
    pub legacy_player_id: i32,
    pub name: String,
    /// « Équipe (Saison) », séparées par des virgules.
    pub teams: String,
}

/// Anciens joueurs libres au même pseudo (casse et ponctuation ignorées) que le nom Discord ou un pseudo en jeu du
/// compte, sans demande de sa part. Simple aide : rien n'est décidé.
pub async fn suggestions(db: &Db, organization_id: Uuid, user_id: Uuid) -> Result<Vec<Suggestion>> {
    Ok(sqlx::query_as!(
        Suggestion,
        r#"with mine as (
               select regexp_replace(lower(x.name), '[^[:alnum:]]', '', 'g') as name from (
                   select discord_username as name from users where id = $2
                   union all select split_part(name, '#', 1) from in_game_names where user_id = $2) x
           )
           select lr.legacy_player_id, min(lr.name) as "name!",
                  string_agg(t.name || ' (' || s.name || ')', ', ' order by s.first_monday) as "teams!"
           from legacy_roster lr
           join season_teams st on st.id = lr.season_team_id join teams t on t.id = st.team_id join seasons s on s.id = st.season_id
           where lr.organization_id = $1
             and regexp_replace(lower(lr.name), '[^[:alnum:]]', '', 'g') in (select name from mine where name <> '')
             and not exists (select 1 from legacy_claims c where c.organization_id = $1 and c.legacy_player_id = lr.legacy_player_id
                             and (c.user_id = $2 or c.status = 'approved'))
           group by lr.legacy_player_id order by 2, 1"#,
        organization_id,
        user_id
    )
    .fetch_all(db)
    .await?)
}

#[derive(Debug, Clone)]
pub struct ClaimInfo {
    pub id: Uuid,
    pub legacy_player_id: i32,
    pub status: LegacyClaimStatus,
    pub user_id: Uuid,
    pub discord_username: String,
    pub in_game_name: Option<String>,
    pub legacy_name: String,
    pub teams: String,
    pub created_at: Ts,
}

/// Demandes de l'organisation (d'un seul compte si `user_id`) : en attente d'abord (les plus anciennes en tête), puis décidées (les plus récentes en tête).
pub async fn list_claims(db: &Db, organization_id: Uuid, user_id: Option<Uuid>) -> Result<Vec<ClaimInfo>> {
    Ok(sqlx::query_as!(
        ClaimInfo,
        r#"select c.id, c.legacy_player_id, c.status as "status: _", c.user_id, u.discord_username,
                  (select n.name from in_game_names n where n.user_id = u.id order by n.valid_from desc, n.created_at desc limit 1) as in_game_name,
                  l.name as "legacy_name!", l.teams as "teams!", c.created_at as "created_at: _"
           from legacy_claims c join users u on u.id = c.user_id
           join lateral (
               select min(lr.name) as name, string_agg(t.name || ' (' || s.name || ')', ', ' order by s.first_monday) as teams
               from legacy_roster lr join season_teams st on st.id = lr.season_team_id
               join teams t on t.id = st.team_id join seasons s on s.id = st.season_id
               where lr.organization_id = c.organization_id and lr.legacy_player_id = c.legacy_player_id
           ) l on l.name is not null
           where c.organization_id = $1 and ($2::uuid is null or c.user_id = $2)
           order by c.status <> 'pending', c.decided_at desc, c.created_at, c.id"#,
        organization_id,
        user_id
    )
    .fetch_all(db)
    .await?)
}

/// Décision du staff. `Pending` = annule une décision ; `Approved` et `Rejected` partent d'une demande en attente.
pub async fn decide(db: &Db, organization_id: Uuid, claim_id: Uuid, staff_user_id: Uuid, to: LegacyClaimStatus) -> Result<()> {
    let undo = to == LegacyClaimStatus::Pending;
    let done = sqlx::query!(
        "update legacy_claims set status = $3, decided_by = case when $5 then null else $4::uuid end,
                decided_at = case when $5 then null else now() end
         where id = $1 and organization_id = $2 and (status <> 'pending') = $5",
        claim_id,
        organization_id,
        to as _,
        staff_user_id,
        undo
    )
    .execute(db)
    .await
    .map_err(|e| match e.as_database_error().and_then(|d| d.constraint()) {
        Some("legacy_claims_approved_player") => Error::LegacyPlayerLinked,
        _ => e.into(),
    })?;
    if done.rows_affected() == 0 { Err(Error::LegacyClaimNotFound) } else { Ok(()) }
}
