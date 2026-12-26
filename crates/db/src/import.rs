//! Import SplatNet 3 (v2) : parties conservées par match, association aux manches, validation ou litige.

use std::collections::HashMap;

use jiff::{SignedDuration, Timestamp};
use splat_core::import::{
    Association, BySide, DatedName, ExpectedGame, ImportDecision, ImportedBattle, MatchScore, RosterPlayer, associate_games,
    decide_import,
};
use splat_core::score::compute_score;
use splat_core::{Mode, Side};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::bot_events::enqueue_bot_event;
use crate::match_scores::games_of;
use crate::scores::{close_dispute, enqueue_result_final, guard_staff_selection};
use crate::{Db, Error, Result, Ts, ts};

/// Fenêtre d'import : de l'heure prévue du match à +2 h 30.
pub const IMPORT_WINDOW: SignedDuration = SignedDuration::from_mins(150);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportOutcome {
    Pending,
    Decided(ImportDecision),
}

/// Partie normalisée et JSON brut SplatNet.
#[derive(Debug, Clone)]
pub struct FetchedBattle {
    pub battle: ImportedBattle,
    pub raw: serde_json::Value,
}

#[derive(Debug, Clone)]
pub struct Source {
    pub user_id: Uuid,
    pub sealed_token: String,
}

#[derive(Debug, Clone)]
pub struct ImportContext {
    pub match_id: Uuid,
    pub organization_id: Uuid,
    pub scheduled_at: Timestamp,
    pub expected: Vec<ExpectedGame>,
    /// Rosters à la date du match.
    pub rosters: BySide<Vec<RosterPlayer>>,
    /// Joueurs liés des deux équipes, jeton chiffré.
    pub sources: Vec<Source>,
    /// Score déjà saisi à la main, s'il est complet.
    pub manual: Option<MatchScore>,
}

/// Matchs importables dont la fenêtre contient `now`.
pub async fn matches_in_import_window(db: &Db, now: Timestamp) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar!(
        "select id from matches m where match_visible(m) and status in ('scheduled', 'in_progress', 'awaiting_validation')
         and scheduled_at <= $1 and scheduled_at > $2 order by scheduled_at, id",
        ts(now) as _,
        ts(now - IMPORT_WINDOW) as _
    )
    .fetch_all(db)
    .await?)
}

pub async fn load_import_context(db: &Db, match_id: Uuid) -> Result<ImportContext> {
    let mut conn = db.acquire().await?;
    let m = sqlx::query!(
        r#"select m.organization_id, m.team_a_id, m.team_b_id, m.scheduled_at as "scheduled_at: Ts",
                  w.id as week_id, w.game0_mode, w.game0_stage
           from matches m join weeks w on w.id = m.week_id where m.id = $1 and match_visible(m)"#,
        match_id
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(Error::MatchNotFound)?;
    let at = m.scheduled_at.ok_or(Error::MatchNotFound)?;

    let planned = sqlx::query!("select number, mode, stage from week_games where week_id = $1 order by number", m.week_id)
        .fetch_all(&mut *conn)
        .await?;
    let picks: HashMap<i32, String> = sqlx::query!(
        r#"select game_number, stage as "stage!" from pickban_actions
           where match_id = $1 and kind = 'pick' and stage is not null order by at"#,
        match_id
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(|p| (p.game_number, p.stage))
    .collect();
    let players = sqlx::query!(
        "select u.id as user_id, u.npln_id, re.season_team_id, nl.session_token as \"sealed_token?\"
         from roster_entries re join users u on u.id = re.user_id left join nintendo_links nl on nl.user_id = u.id
         where re.season_team_id in ($1, $2) and re.joined_at <= $3 and (re.left_at is null or re.left_at > $3)
         order by re.joined_at, u.id",
        m.team_a_id,
        m.team_b_id,
        at as _
    )
    .fetch_all(&mut *conn)
    .await?;
    let user_ids: Vec<Uuid> = players.iter().map(|p| p.user_id).collect();
    let names = sqlx::query!(
        r#"select user_id, name, valid_from as "valid_from: Ts" from in_game_names where user_id = any($1)"#,
        &user_ids
    )
    .fetch_all(&mut *conn)
    .await?;

    let mut expected: Vec<ExpectedGame> = planned
        .iter()
        .filter_map(|g| {
            Some(ExpectedGame {
                number: g.number,
                mode: Mode::parse(&g.mode)?,
                stage: g.stage.clone().or_else(|| picks.get(&g.number).cloned()),
            })
        })
        .collect();
    if let Some(mode) = m.game0_mode.as_deref().and_then(Mode::parse) {
        expected.insert(0, ExpectedGame { number: 0, mode, stage: m.game0_stage.clone() });
    }
    let mut rosters = BySide::<Vec<RosterPlayer>>::default();
    for p in &players {
        let side = if p.season_team_id == m.team_a_id { Side::A } else { Side::B };
        rosters.get_mut(side).push(RosterPlayer {
            user_id: p.user_id.to_string(),
            npln_id: p.npln_id.clone(),
            names: names
                .iter()
                .filter(|n| n.user_id == p.user_id)
                .map(|n| DatedName { name: n.name.clone(), valid_from: n.valid_from.to_jiff() })
                .collect(),
        });
    }
    let manual_games = games_of(&mut conn, &[match_id]).await?.remove(&match_id).unwrap_or_default();
    Ok(ImportContext {
        match_id,
        organization_id: m.organization_id,
        scheduled_at: at.to_jiff(),
        expected,
        rosters,
        sources: players
            .iter()
            .filter_map(|p| Some(Source { user_id: p.user_id, sealed_token: p.sealed_token.clone()? }))
            .collect(),
        manual: compute_score(&manual_games).ok().map(|s| MatchScore { a: s.a, b: s.b }),
    })
}

async fn stored_battles(conn: &mut PgConnection, match_id: Uuid) -> Result<Vec<(String, ImportedBattle)>> {
    let rows = sqlx::query!(
        "select battle_id, battle from imported_battles where match_id = $1 order by created_at, battle_id",
        match_id
    )
    .fetch_all(conn)
    .await?;
    rows.into_iter()
        .map(|r| Ok((r.battle_id, serde_json::from_value(r.battle).map_err(|e| Error::Import(e.to_string()))?)))
        .collect()
}

/// Importe les parties d'un joueur lié : elles s'ajoutent à celles déjà conservées pour le match (autres cycles,
/// autres joueurs liés), puis le tout est ré-associé. Si un vainqueur à 4 manches est associé, écrit manches et
/// compositions puis valide le match ou ouvre un litige.
pub async fn apply_import(
    db: &Db,
    ctx: &ImportContext,
    source_user_id: Uuid,
    fetched: &[FetchedBattle],
) -> Result<ImportOutcome> {
    let end = ctx.scheduled_at + IMPORT_WINDOW;
    let mut tx = db.begin().await?;
    for f in fetched.iter().filter(|f| f.battle.played_at >= ctx.scheduled_at && f.battle.played_at < end) {
        let battle = serde_json::to_value(&f.battle).map_err(|e| Error::Import(e.to_string()))?;
        sqlx::query!(
            "insert into imported_battles (organization_id, match_id, battle_id, source_user_id, played_at, battle, raw)
             values ($1, $2, $3, $4, $5, $6, $7) on conflict do nothing",
            ctx.organization_id,
            ctx.match_id,
            f.battle.id,
            source_user_id,
            ts(f.battle.played_at) as _,
            battle,
            f.raw
        )
        .execute(&mut *tx)
        .await?;
    }
    let stored: Vec<ImportedBattle> = stored_battles(&mut tx, ctx.match_id).await?.into_iter().map(|(_, b)| b).collect();

    // ponytail: une même partie vue par deux joueurs liés a des ids SplatNet différents ; on la reconnaît à
    // l'horodatage, au mode et à la carte. Deux lectures : première version vue, ou dernière version vue.
    let key = |b: &ImportedBattle| (b.played_at, b.mode, b.stage.clone());
    let dedup = |iter: &mut dyn Iterator<Item = &ImportedBattle>| {
        let mut seen = vec![];
        let mut out = vec![];
        for b in iter {
            if !seen.contains(&key(b)) {
                seen.push(key(b));
                out.push(b.clone());
            }
        }
        out
    };
    let first_seen = dedup(&mut stored.iter());
    let last_seen = dedup(&mut stored.iter().rev());
    let first = associate_games(&ctx.expected, &ctx.rosters, &first_seen, false);
    let last = associate_games(&ctx.expected, &ctx.rosters, &last_seen, false);
    let divergent = first.wins() != last.wins();
    let (assoc, other) = if first.complete || !last.complete { (first, last) } else { (last, first) };
    let outcome = persist(&mut tx, ctx, &assoc, divergent.then(|| other.wins()), None).await?;
    tx.commit().await?;
    Ok(outcome)
}

/// Secours staff : manches sélectionnées, dans l'ordre, parmi les parties importées conservées du match.
/// Refusée sans rien écrire si une partie est inconnue ou choisie deux fois, si une partie choisie n'est pas
/// utilisée (après la manche décisive), si elle est incomplète sur un match déjà décidé (manches désynchronisées), ou si
/// elle inverse le vainqueur d'un tour de playoffs déjà suivi. Un litige est fermé au nom du staff si le match est validé.
pub async fn select_battles_by_staff(
    db: &Db,
    match_id: Uuid,
    staff_user_id: Uuid,
    battle_ids: &[String],
) -> Result<ImportOutcome> {
    let ctx = load_import_context(db, match_id).await?;
    let mut tx = db.begin().await?;
    let stored = stored_battles(&mut tx, match_id).await?;
    if battle_ids.iter().enumerate().any(|(i, id)| battle_ids[..i].contains(id)) {
        return Err(Error::Import("une partie est choisie plusieurs fois".into()));
    }
    let battles = battle_ids
        .iter()
        .map(|id| stored.iter().find(|(bid, _)| bid == id).map(|(_, b)| b.clone()))
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| Error::Import("partie importée inconnue pour ce match".into()))?;
    let assoc = associate_games(&ctx.expected, &ctx.rosters, &battles, true);
    if assoc.games.len() < battles.len() {
        return Err(Error::Import(format!(
            "{} partie(s) choisie(s) en trop, après la manche décisive ou au-delà des manches prévues",
            battles.len() - assoc.games.len()
        )));
    }
    if !assoc.complete {
        let decided = sqlx::query_scalar!(
            r#"select status in ('validated', 'disputed', 'forfeit', 'not_played')
                      or exists (select 1 from games where match_id = $1) as "decided!"
               from matches where id = $1"#,
            match_id
        )
        .fetch_one(&mut *tx)
        .await?;
        if decided {
            return Err(Error::Import(
                "sélection incomplète sur un match déjà décidé : aucune équipe n'atteint 4 victoires".into(),
            ));
        }
    }
    let wins = assoc.wins();
    let new = assoc.complete.then_some((wins.a, wins.b));
    let corrected = guard_staff_selection(&mut tx, match_id, new, !assoc.unregistered.is_empty()).await?;
    let outcome = persist(&mut tx, &ctx, &assoc, None, Some((staff_user_id, corrected))).await?;
    tx.commit().await?;
    Ok(outcome)
}

/// Conservation : à la validation d'un match (par import, saisie manuelle ou staff), seules les parties associées restent.
pub async fn purge_unassociated_battles(conn: &mut PgConnection, match_id: Uuid) -> Result<()> {
    sqlx::query!("delete from imported_battles where match_id = $1 and game_number is null", match_id).execute(conn).await?;
    Ok(())
}

fn uuid(s: &str) -> Result<Uuid> {
    s.parse().map_err(|_| Error::Import(format!("identifiant invalide : {s}")))
}

async fn persist(
    conn: &mut PgConnection,
    ctx: &ImportContext,
    assoc: &Association,
    other_import: Option<MatchScore>,
    // Sélection staff : `(id du staff, corrected)`, où `corrected` dit si un résultat final déjà publié change.
    staff: Option<(Uuid, bool)>,
) -> Result<ImportOutcome> {
    let (match_id, org) = (ctx.match_id, ctx.organization_id);
    sqlx::query!("update imported_battles set game_number = null where match_id = $1", match_id).execute(&mut *conn).await?;
    for g in &assoc.games {
        sqlx::query!(
            "update imported_battles set game_number = $3 where match_id = $1 and battle_id = $2",
            match_id,
            g.battle_id,
            g.number
        )
        .execute(&mut *conn)
        .await?;
    }
    for b in &assoc.npln_bindings {
        // Un id npln déjà porté par un autre compte n'est pas rattaché (contrainte d'unicité).
        sqlx::query!(
            "update users set npln_id = $2 where id = $1 and npln_id is null
             and not exists (select 1 from users u where u.npln_id = $2)",
            uuid(&b.user_id)?,
            b.npln_id
        )
        .execute(&mut *conn)
        .await?;
    }
    if !assoc.complete {
        // Aucune manche trouvée : le match n'a pas commencé, son pick/ban et ses cartes restent modifiables.
        if !assoc.games.is_empty() {
            sqlx::query!("update matches set status = 'in_progress' where id = $1 and status = 'scheduled'", match_id)
                .execute(&mut *conn)
                .await?;
        }
        return Ok(ImportOutcome::Pending);
    }
    let decision = decide_import(assoc.wins(), ctx.manual, other_import, !assoc.unregistered.is_empty());

    // L'import fait foi : il remplace les manches saisies à la main (compositions supprimées en cascade).
    sqlx::query!("delete from games where match_id = $1", match_id).execute(&mut *conn).await?;
    for g in &assoc.games {
        sqlx::query!(
            "insert into games (organization_id, match_id, number, mode, stage, winner) values ($1, $2, $3, $4, $5, $6)",
            org,
            match_id,
            g.number,
            g.mode.code(),
            g.stage,
            g.winner.code()
        )
        .execute(&mut *conn)
        .await?;
        for side in [Side::A, Side::B] {
            for user in g.composition.get(side) {
                sqlx::query!(
                    "insert into game_players (organization_id, match_id, game_number, side, user_id) values ($1, $2, $3, $4, $5)",
                    org,
                    match_id,
                    g.number,
                    side.code(),
                    uuid(user)?
                )
                .execute(&mut *conn)
                .await?;
            }
        }
    }
    let reason = match decision {
        ImportDecision::DisputeUnregistered => Some("Joueur non inscrit détecté par l'import"),
        ImportDecision::DisputeImports => Some("Imports divergents"),
        _ => None,
    };
    // Garde d'idempotence : litige et notifications seulement au changement d'état (un match déjà en litige n'en
    // ouvre pas un second, un match déjà validé ne renotifie pas). Événements dans la transaction de la décision.
    if let Some(reason) = reason {
        let opened = sqlx::query_scalar!(
            "update matches set status = 'disputed' where id = $1 and status <> 'disputed' returning id",
            match_id
        )
        .fetch_optional(&mut *conn)
        .await?;
        if opened.is_some() {
            let details = serde_json::json!({ "unregistered": assoc.unregistered });
            let dispute_id = sqlx::query_scalar!(
                "insert into disputes (organization_id, match_id, reason, details) values ($1, $2, $3, $4) returning id",
                org,
                match_id,
                reason,
                details
            )
            .fetch_one(&mut *conn)
            .await?;
            let payload = serde_json::json!({ "match_id": match_id, "dispute_id": dispute_id });
            enqueue_bot_event(conn, org, "dispute.opened", &payload).await?;
        }
    } else {
        let validated = sqlx::query_scalar!(
            "update matches set status = 'validated', validation_deadline = null, forfeit_loser = null,
             historical_score_a = null, historical_score_b = null where id = $1 and status <> 'validated' returning id",
            match_id
        )
        .fetch_optional(&mut *conn)
        .await?;
        // Les manches importées font foi, y compris sur un match déjà validé : plus de score historique.
        sqlx::query!("update matches set historical_score_a = null, historical_score_b = null where id = $1", match_id)
            .execute(&mut *conn)
            .await?;
        if let (Some(_), ImportDecision::ValidateDivergent, Some(manual)) = (validated, decision, ctx.manual) {
            let payload = serde_json::json!({ "match_id": match_id, "manual": { "a": manual.a, "b": manual.b } });
            enqueue_bot_event(conn, org, "match.import_divergent", &payload).await?;
        }
        let corrected = staff.is_some_and(|(_, c)| c);
        if let Some((staff_user_id, _)) = staff {
            close_dispute(conn, match_id, staff_user_id, None).await?;
        }
        // Annonce dans `#résultats` au passage à `validated`, ou si le staff change un résultat déjà publié ; manches
        // déjà écrites ci-dessus, dans la même transaction.
        if validated.is_some() || corrected {
            enqueue_result_final(conn, org, match_id, corrected).await?;
        }
        purge_unassociated_battles(conn, match_id).await?;
    }
    Ok(ImportOutcome::Decided(decision))
}

#[derive(Debug, Clone)]
pub struct StoredBattle {
    pub battle_id: String,
    pub played_at: Ts,
    pub game_number: Option<i32>,
    pub battle: ImportedBattle,
}

/// Parties importées d'un match (historique où le staff sélectionne les manches).
pub async fn imported_battles_of(db: &Db, match_id: Uuid) -> Result<Vec<StoredBattle>> {
    let rows = sqlx::query!(
        r#"select battle_id, played_at as "played_at: Ts", game_number, battle from imported_battles
           where match_id = $1 order by played_at"#,
        match_id
    )
    .fetch_all(db)
    .await?;
    rows.into_iter()
        .map(|r| {
            Ok(StoredBattle {
                battle_id: r.battle_id,
                played_at: r.played_at,
                game_number: r.game_number,
                battle: serde_json::from_value(r.battle).map_err(|e| Error::Import(e.to_string()))?,
            })
        })
        .collect()
}
