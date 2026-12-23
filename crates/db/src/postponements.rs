//! Reports : demande, accord adverse, validation staff, traitement à l'échéance (SPEC §8).
//!
//! Contrat : le rôle staff de `staff_user_id` est contrôlé par l'appelant (comme `admin.rs`), pas ici.

use jiff::Timestamp;
use splat_core::Side;
use splat_core::postpone::{
    DeadlineInput, DeadlineOutcome, StaffReason, TeamPostponeCtx, can_request_postpone, resolve_deadline,
};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::bot_events::enqueue_bot_event;
use crate::scores::enqueue_result_final;
use crate::teams::{assert_captain, captain_side};
use crate::{Db, Error, MatchKind, MatchStatus, PostponementStatus, Result, Ts, WeekKind};

struct MatchRow {
    organization_id: Uuid,
    division_id: Uuid,
    team_a_id: Uuid,
    team_b_id: Uuid,
    kind: MatchKind,
    status: MatchStatus,
    week_kind: WeekKind,
    /// Échéance : fin de la semaine, ou de la pré-saison pour un match libre.
    deadline: Ts,
}

/// Verrouille le match pour la durée de la transaction. Un match en brouillon est introuvable.
async fn lock_match(conn: &mut PgConnection, match_id: Uuid) -> Result<MatchRow> {
    // Verrou seul d'abord, lecture jointe ensuite : un `for update of m` sur la jointure
    // ignorerait la ligne si un concurrent vient de changer `week_id` (rattrapage), car
    // Postgres réévalue la jointure avec l'ancienne ligne `weeks`.
    sqlx::query_scalar!("select id from matches where id = $1 for update", match_id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or(Error::MatchNotFound)?;
    sqlx::query_as!(
        MatchRow,
        r#"select m.organization_id, m.division_id, m.team_a_id, m.team_b_id, m.kind as "kind: MatchKind",
                  m.status as "status: MatchStatus", w.kind as "week_kind: WeekKind",
                  case when m.preseason_origin = 'free' then (select max(x.ends_at) from weeks x where x.division_id = m.division_id) else w.ends_at end as "deadline!: Ts"
           from matches m join weeks w on w.id = m.week_id
           where m.id = $1 and match_visible(m)"#,
        match_id
    )
    .fetch_optional(conn)
    .await?
    .ok_or(Error::MatchNotFound)
}

/// Verrouille les équipes (ids triés, pas d'interblocage) : le quota est propre à l'équipe, pas au match.
async fn lock_teams(conn: &mut PgConnection, mut ids: Vec<Uuid>) -> Result<()> {
    ids.sort();
    for id in ids {
        sqlx::query_scalar!("select id from season_teams where id = $1 for update", id).fetch_optional(&mut *conn).await?;
    }
    Ok(())
}

async fn ctx(conn: &mut PgConnection, season_team_id: Uuid) -> Result<TeamPostponeCtx> {
    let r = sqlx::query!(
        r#"select count(*) as "used!",
                  count(*) filter (where status in ('pending_team', 'pending_staff')) as "pending!"
           from postponements where season_team_id = $1 and status <> 'rejected'"#,
        season_team_id
    )
    .fetch_one(conn)
    .await?;
    Ok(TeamPostponeCtx { used: r.used as i32, pending: r.pending as i32 })
}

/// `used` : reports en attente ou approuvés de l'équipe ; `pending` : ceux encore en attente.
pub async fn team_postpone_ctx(db: &Db, season_team_id: Uuid) -> Result<TeamPostponeCtx> {
    ctx(&mut *db.acquire().await?, season_team_id).await
}

/// Un capitaine d'une des deux équipes demande le report ; l'autre équipe doit ensuite répondre.
pub async fn request_postponement(db: &Db, match_id: Uuid, by_user_id: Uuid, _now: Timestamp) -> Result<Uuid> {
    let mut tx = db.begin().await?;
    let m = lock_match(&mut tx, match_id).await?;
    let side = captain_side(&mut tx, by_user_id, m.team_a_id, m.team_b_id).await?.ok_or(Error::NotCaptain)?;
    if !matches!(m.status, MatchStatus::Unscheduled | MatchStatus::Scheduled) {
        return Err(Error::MatchNotPostponable);
    }
    if m.week_kind == WeekKind::Catchup {
        return Err(Error::AlreadyInCatchup);
    }
    let team = if side == Side::A { m.team_a_id } else { m.team_b_id };
    lock_teams(&mut tx, vec![team]).await?;
    if !can_request_postpone(ctx(&mut tx, team).await?, m.kind.to_core()) {
        return Err(Error::PostponeQuota);
    }
    let id = sqlx::query_scalar!(
        "insert into postponements (organization_id, match_id, season_team_id) values ($1, $2, $3) returning id",
        m.organization_id,
        match_id,
        team
    )
    .fetch_one(&mut *tx)
    .await?;
    let payload = serde_json::json!({ "match_id": match_id, "postponement_id": id });
    enqueue_bot_event(&mut tx, m.organization_id, "postponement.requested", &payload).await?;
    tx.commit().await?;
    Ok(id)
}

struct PostponementRow {
    match_id: Uuid,
    season_team_id: Uuid,
    status: PostponementStatus,
}

/// Ordre de verrous unique (match puis report), comme `request_postponement`/`apply_deadline` : évite les 40P01.
/// `match_id` est immuable, on peut donc le lire sans verrou ; le statut est relu sous verrou.
async fn lock_both(conn: &mut PgConnection, id: Uuid) -> Result<(PostponementRow, MatchRow)> {
    let match_id = sqlx::query_scalar!("select match_id from postponements where id = $1", id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or(Error::PostponementNotFound)?;
    let m = lock_match(&mut *conn, match_id).await?;
    Ok((lock_postponement(conn, id).await?, m))
}

async fn lock_postponement(conn: &mut PgConnection, id: Uuid) -> Result<PostponementRow> {
    sqlx::query_as!(
        PostponementRow,
        r#"select match_id, season_team_id, status as "status: PostponementStatus"
           from postponements where id = $1 for update"#,
        id
    )
    .fetch_optional(conn)
    .await?
    .ok_or(Error::PostponementNotFound)
}

async fn set_status(conn: &mut PgConnection, id: Uuid, status: PostponementStatus) -> Result<()> {
    sqlx::query!("update postponements set status = $2 where id = $1", id, status as _).execute(conn).await?;
    Ok(())
}

/// Le capitaine de l'autre équipe accepte (`pending_staff`) ou refuse (`rejected`).
pub async fn respond_to_postponement(db: &Db, postponement_id: Uuid, by_user_id: Uuid, accept: bool) -> Result<()> {
    let mut tx = db.begin().await?;
    let (p, m) = lock_both(&mut tx, postponement_id).await?;
    if p.status != PostponementStatus::PendingTeam {
        return Err(Error::PostponementWrongState);
    }
    let other = if p.season_team_id == m.team_a_id { m.team_b_id } else { m.team_a_id };
    assert_captain(&mut tx, by_user_id, other).await?;
    // Match joué ou décidé entre-temps : on ne l'envoie plus au staff (un refus reste possible, il libère le quota).
    if accept && !matches!(m.status, MatchStatus::Unscheduled | MatchStatus::Scheduled) {
        return Err(Error::MatchNotPostponable);
    }
    set_status(&mut tx, postponement_id, if accept { PostponementStatus::PendingStaff } else { PostponementStatus::Rejected })
        .await?;
    if accept {
        let payload = serde_json::json!({ "postponement_id": postponement_id });
        enqueue_bot_event(&mut tx, m.organization_id, "postponement.pending_staff", &payload).await?;
    }
    let payload = serde_json::json!({ "match_id": p.match_id, "postponement_id": postponement_id, "accepted": accept });
    enqueue_bot_event(&mut tx, m.organization_id, "postponement.answered", &payload).await?;
    tx.commit().await?;
    Ok(())
}

/// Le staff valide (match déplacé en rattrapage) ou refuse.
// ponytail: `staff_user_id` non historisé (aucune colonne, pas de migration) ; à ajouter avec un journal d'audit.
pub async fn decide_postponement(
    db: &Db,
    postponement_id: Uuid,
    _staff_user_id: Uuid,
    approve: bool,
    _now: Timestamp,
) -> Result<()> {
    let mut tx = db.begin().await?;
    let (p, m) = lock_both(&mut tx, postponement_id).await?;
    if p.status != PostponementStatus::PendingStaff {
        return Err(Error::PostponementWrongState);
    }
    let (mut approve, mut superseded) = (approve, false);
    if approve {
        // Match déjà déplacé ou terminé entre-temps : la demande devient sans objet, on la rejette.
        if matches!(m.status, MatchStatus::Unscheduled | MatchStatus::Scheduled) && m.week_kind != WeekKind::Catchup {
            move_to_catchup(&mut tx, p.match_id, m.division_id).await?;
        } else {
            (approve, superseded) = (false, true);
        }
    }
    set_status(&mut tx, postponement_id, if approve { PostponementStatus::Approved } else { PostponementStatus::Rejected })
        .await?;
    let mut payload = serde_json::json!({ "match_id": p.match_id, "postponement_id": postponement_id, "approved": approve });
    if superseded {
        payload["superseded"] = true.into();
    }
    enqueue_bot_event(&mut tx, m.organization_id, "postponement.decided", &payload).await?;
    tx.commit().await?;
    Ok(())
}

/// Première semaine de rattrapage de la division ; `original_week_id` ne change pas.
async fn move_to_catchup(conn: &mut PgConnection, match_id: Uuid, division_id: Uuid) -> Result<()> {
    let week = sqlx::query_scalar!(
        "select id from weeks where division_id = $1 and kind = 'catchup' order by index limit 1",
        division_id
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(Error::WeekNotFound)?;
    // Nouvelle semaine : relance et rappel à refaire (#94).
    sqlx::query!(
        "update matches set week_id = $2, status = 'unscheduled', scheduled_at = null, nudge_sent_at = null, reminder_sent_at = null
         where id = $1",
        match_id,
        week
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!("update slot_proposals set status = 'withdrawn' where match_id = $1 and status = 'open'", match_id)
        .execute(&mut *conn)
        .await?;
    // Les autres demandes en attente sur ce match n'ont plus d'objet (sinon elles bloquent le quota).
    sqlx::query!(
        "update postponements set status = 'rejected' where match_id = $1 and status in ('pending_team', 'pending_staff')",
        match_id
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Report en rattrapage décidé par le staff (E13) : ne compte dans le quota de personne. Aucune ligne
/// `postponements` n'est créée ; les demandes d'équipe encore en attente sur ce match sont rejetées (sans objet :
/// sinon elles garderaient un quota bloqué). Événement `postponement.decided` sans `postponement_id`.
// ponytail: `staff_user_id` et `now` non historisés (aucune colonne, pas de migration) ; à ajouter avec un journal d'audit.
pub async fn staff_postpone(db: &Db, match_id: Uuid, _staff_user_id: Uuid, _now: Timestamp) -> Result<()> {
    let mut tx = db.begin().await?;
    let m = lock_match(&mut tx, match_id).await?;
    if !matches!(m.status, MatchStatus::StaffDecision | MatchStatus::Scheduled | MatchStatus::Unscheduled) {
        return Err(Error::MatchNotPostponable);
    }
    if m.week_kind == WeekKind::Catchup {
        return Err(Error::AlreadyInCatchup);
    }
    move_to_catchup(&mut tx, match_id, m.division_id).await?;
    let payload = serde_json::json!({ "match_id": match_id, "postponement_id": null, "approved": true });
    enqueue_bot_event(&mut tx, m.organization_id, "postponement.decided", &payload).await?;
    tx.commit().await?;
    Ok(())
}

/// Traite un match à l'échéance de sa semaine. `None` : rien à faire (statut terminal, ou semaine actuelle pas
/// encore échue : `now` <= `ends_at`, borne inclusive : garde d'idempotence, un match reporté change de semaine). L'appelant (#93) décide
/// du moment.
pub async fn apply_deadline(db: &Db, match_id: Uuid, now: Timestamp) -> Result<Option<DeadlineOutcome>> {
    let mut tx = db.begin().await?;
    let m = lock_match(&mut tx, match_id).await?;
    // Départage (#82) : ni report automatique (aucun rattrapage après lui) ni forfait, le staff tranche.
    if m.kind == MatchKind::Tiebreak
        || !matches!(m.status, MatchStatus::Unscheduled | MatchStatus::Scheduled | MatchStatus::InProgress)
        || now <= m.deadline.to_jiff()
    {
        return Ok(None);
    }
    // Saison terminée (ou pas lancée) : aucune sanction, même par appel direct. La pré-saison (jamais sanctionnée)
    // se joue pendant les inscriptions : pas de garde de statut pour elle.
    let running = m.kind == MatchKind::Preseason
        || sqlx::query_scalar!(
            r#"select s.status = 'running' as "running!" from divisions d join seasons s on s.id = d.season_id where d.id = $1"#,
            m.division_id
        )
        .fetch_optional(&mut *tx)
        .await?
            == Some(true);
    if !running {
        return Ok(None);
    }
    lock_teams(&mut tx, vec![m.team_a_id, m.team_b_id]).await?;
    let outcome = resolve_deadline(DeadlineInput {
        kind: m.kind.to_core(),
        scheduled: m.status != MatchStatus::Unscheduled,
        in_catchup: m.week_kind == WeekKind::Catchup,
        a: ctx(&mut tx, m.team_a_id).await?,
        b: ctx(&mut tx, m.team_b_id).await?,
    });
    // Issue annoncée dans le fil (`match.deadline_applied`) ; la pré-saison n'en a pas.
    let mut announced = serde_json::json!({ "match_id": match_id });
    match outcome {
        DeadlineOutcome::AutoPostpone => {
            announced["outcome"] = "auto_postpone".into();
            for team in [m.team_a_id, m.team_b_id] {
                sqlx::query!(
                    "insert into postponements (organization_id, match_id, season_team_id, automatic, status)
                     values ($1, $2, $3, true, 'approved')",
                    m.organization_id,
                    match_id,
                    team
                )
                .execute(&mut *tx)
                .await?;
            }
            move_to_catchup(&mut tx, match_id, m.division_id).await?;
        }
        DeadlineOutcome::Forfeit { loser } => {
            let loser = if loser == Side::A { "A" } else { "B" };
            announced["outcome"] = "forfeit".into();
            announced["loser"] = loser.into();
            sqlx::query!("update matches set status = 'forfeit', forfeit_loser = $2 where id = $1", match_id, loser)
                .execute(&mut *tx)
                .await?;
            enqueue_result_final(&mut tx, m.organization_id, match_id, false).await?;
        }
        DeadlineOutcome::StaffDecision { reason } => {
            sqlx::query!("update matches set status = 'staff_decision' where id = $1", match_id).execute(&mut *tx).await?;
            let reason = match reason {
                StaffReason::BothOverQuota => "both_over_quota",
                StaffReason::ScheduledNotPlayed => "scheduled_not_played",
                StaffReason::CatchupNotPlayed => "catchup_not_played",
                StaffReason::PlayoffNotPlayed => "playoff_not_played",
            };
            let payload = serde_json::json!({ "match_id": match_id, "reason": reason });
            enqueue_bot_event(&mut tx, m.organization_id, "match.staff_decision", &payload).await?;
            announced["outcome"] = "staff_decision".into();
            announced["reason"] = reason.into();
        }
        // Pré-saison : « non joué », sans report, forfait ni sanction. Le staff est prévenu par [`report_not_played`].
        DeadlineOutcome::NotPlayed => {
            sqlx::query!("update matches set status = 'not_played' where id = $1", match_id).execute(&mut *tx).await?;
        }
    }
    if announced.get("outcome").is_some() {
        enqueue_bot_event(&mut tx, m.organization_id, "match.deadline_applied", &announced).await?;
    }
    tx.commit().await?;
    Ok(Some(outcome))
}

/// Matchs à traiter par [`apply_deadline`] : saison en cours, non terminés, hors pré-saison (jamais de sanction) et
/// départage (laissé au staff), semaine échue.
pub async fn matches_past_deadline(db: &Db, now: Timestamp) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar!(
        "select m.id from matches m join weeks w on w.id = m.week_id
         join divisions d on d.id = m.division_id join seasons s on s.id = d.season_id
         where s.status = 'running' and m.status in ('unscheduled', 'scheduled', 'in_progress') and m.kind::text not in ('preseason', 'tiebreak') and w.ends_at < $1
         order by w.ends_at, m.id",
        crate::ts(now) as Ts
    )
    .fetch_all(db)
    .await?)
}

/// Matchs de pré-saison à passer « non joués » par [`apply_deadline`] : non terminés, semaine échue (match libre : la
/// pré-saison entière), hors brouillons, quel que soit le statut de la saison (la pré-saison se joue pendant les inscriptions).
pub async fn preseason_matches_past_deadline(db: &Db, now: Timestamp) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar!(
        "select m.id from matches m join weeks w on w.id = m.week_id
         where m.kind = 'preseason' and match_visible(m) and m.status in ('unscheduled', 'scheduled', 'in_progress')
           and case when m.preseason_origin = 'free' then (select max(x.ends_at) from weeks x where x.division_id = m.division_id) else w.ends_at end < $1
         order by w.ends_at, m.id",
        crate::ts(now) as Ts
    )
    .fetch_all(db)
    .await?)
}

/// Signale au staff les matchs de pré-saison « non joués » pas encore signalés : un événement `preseason.matches_not_played`
/// `{season_id, match_ids}` par saison, aucun s'il n'y a rien de nouveau. À appeler une fois toutes les échéances
/// appliquées, sinon la liste serait incomplète. Les événements enfilés servent de mémoire : un redémarrage ne répète rien.
/// Renvoie le nombre de matchs signalés.
pub async fn report_not_played(db: &Db) -> Result<usize> {
    const KIND: &str = "preseason.matches_not_played";
    let mut tx = db.begin().await?;
    // Deux bots en même temps (déploiement) : le second attend ici, puis voit l'événement du premier.
    sqlx::query!("select id from divisions where kind = 'preseason' order by id for no key update").fetch_all(&mut *tx).await?;
    let seasons = sqlx::query!(
        r#"select m.organization_id, d.season_id, array_agg(m.id) as "match_ids!"
           from matches m join divisions d on d.id = m.division_id
           where m.kind = 'preseason' and m.status = 'not_played' and match_visible(m)
             and not exists (select 1 from bot_events e where e.kind = $1 and e.payload->'match_ids' ? m.id::text)
           group by m.organization_id, d.season_id order by d.season_id"#,
        KIND
    )
    .fetch_all(&mut *tx)
    .await?;
    let mut reported = 0;
    for s in seasons {
        reported += s.match_ids.len();
        let payload = serde_json::json!({ "season_id": s.season_id, "match_ids": s.match_ids });
        enqueue_bot_event(&mut tx, s.organization_id, KIND, &payload).await?;
    }
    tx.commit().await?;
    Ok(reported)
}

#[derive(Debug, Clone)]
pub struct PostponementView {
    pub id: Uuid,
    pub match_id: Uuid,
    pub season_team_id: Uuid,
    pub team_name: String,
    pub automatic: bool,
    pub status: PostponementStatus,
    pub created_at: Ts,
}

/// Reports en attente de validation staff, éventuellement d'une division (pour #80).
pub async fn pending_postponements(db: &Db, organization_id: Uuid, division_id: Option<Uuid>) -> Result<Vec<PostponementView>> {
    Ok(sqlx::query_as!(
        PostponementView,
        r#"select p.id, p.match_id, p.season_team_id, t.name as team_name, p.automatic,
                  p.status as "status: PostponementStatus", p.created_at as "created_at: Ts"
           from postponements p
           join matches m on m.id = p.match_id
           join season_teams st on st.id = p.season_team_id
           join teams t on t.id = st.team_id
           where p.organization_id = $1 and p.status = 'pending_staff' and ($2::uuid is null or m.division_id = $2)
           order by p.created_at, p.id"#,
        organization_id,
        division_id
    )
    .fetch_all(db)
    .await?)
}

pub async fn postponements_of_match(db: &Db, match_id: Uuid) -> Result<Vec<PostponementView>> {
    Ok(sqlx::query_as!(
        PostponementView,
        r#"select p.id, p.match_id, p.season_team_id, t.name as team_name, p.automatic,
                  p.status as "status: PostponementStatus", p.created_at as "created_at: Ts"
           from postponements p
           join season_teams st on st.id = p.season_team_id
           join teams t on t.id = st.team_id
           where p.match_id = $1
           order by p.created_at, p.id"#,
        match_id
    )
    .fetch_all(db)
    .await?)
}

/// Report en attente du staff, vu par la file `/admin/a-traiter`.
#[derive(Debug, Clone)]
pub struct QueuePostponement {
    pub id: Uuid,
    pub match_id: Uuid,
    pub division_name: String,
    pub team_a: String,
    pub team_b: String,
    /// Équipe qui a demandé le report.
    pub requested_by: String,
    pub created_at: Ts,
    /// Semaine de rattrapage de destination (la première de la division), si elle existe.
    pub catchup_index: Option<i32>,
    pub catchup_starts_at: Option<Ts>,
    pub catchup_ends_at: Option<Ts>,
}

/// Reports `pending_staff` de l'organisation ; `divisions` : `None` = toutes.
pub async fn queue_postponements(db: &Db, organization_id: Uuid, divisions: Option<&[Uuid]>) -> Result<Vec<QueuePostponement>> {
    Ok(sqlx::query_as!(
        QueuePostponement,
        r#"select p.id, p.match_id, dv.name as division_name, ta.name as team_a, tb.name as team_b, t.name as requested_by,
                  p.created_at as "created_at: Ts", cw.index as "catchup_index?",
                  cw.starts_at as "catchup_starts_at?: Ts", cw.ends_at as "catchup_ends_at?: Ts"
           from postponements p
           join matches m on m.id = p.match_id
           join divisions dv on dv.id = m.division_id
           join season_teams st on st.id = p.season_team_id join teams t on t.id = st.team_id
           join season_teams sa on sa.id = m.team_a_id join teams ta on ta.id = sa.team_id
           join season_teams sb on sb.id = m.team_b_id join teams tb on tb.id = sb.team_id
           left join lateral (select index, starts_at, ends_at from weeks
                              where division_id = m.division_id and kind = 'catchup' order by index limit 1) cw on true
           where p.organization_id = $1 and p.status = 'pending_staff' and ($2::uuid[] is null or m.division_id = any($2))
           order by p.created_at, p.id"#,
        organization_id,
        divisions
    )
    .fetch_all(db)
    .await?)
}

/// Organisation d'un report (cloisonnement par l'appelant) ; `None` s'il n'existe pas.
pub async fn postponement_organization(db: &Db, postponement_id: Uuid) -> Result<Option<Uuid>> {
    Ok(sqlx::query_scalar!("select organization_id from postponements where id = $1", postponement_id).fetch_optional(db).await?)
}

/// Demande de report telle que le bot l'affiche dans le fil du match (#89).
#[derive(Debug, Clone)]
pub struct PostponementMessage {
    pub id: Uuid,
    pub match_id: Uuid,
    /// Équipe qui a demandé le report.
    pub season_team_id: Uuid,
    pub team_name: String,
    pub status: PostponementStatus,
    pub discord_message_id: Option<String>,
}

/// Reports du match, du plus ancien au plus récent.
pub async fn postponement_messages(db: &Db, match_id: Uuid) -> Result<Vec<PostponementMessage>> {
    Ok(sqlx::query_as!(
        PostponementMessage,
        r#"select p.id, p.match_id, p.season_team_id, t.name as team_name,
                  p.status as "status: PostponementStatus", p.discord_message_id
           from postponements p
           join season_teams st on st.id = p.season_team_id join teams t on t.id = st.team_id
           where p.match_id = $1
           order by p.created_at, p.id"#,
        match_id
    )
    .fetch_all(db)
    .await?)
}

pub async fn set_postponement_message(db: &Db, postponement_id: Uuid, message_id: &str) -> Result<()> {
    sqlx::query!("update postponements set discord_message_id = $2 where id = $1", postponement_id, message_id)
        .execute(db)
        .await?;
    Ok(())
}

/// Type du match (le bouton du fil refuse d'emblée playoffs et pré-saison) ; `None` s'il n'existe pas.
pub async fn match_kind(db: &Db, match_id: Uuid) -> Result<Option<MatchKind>> {
    Ok(sqlx::query_scalar!(r#"select kind as "kind: MatchKind" from matches where id = $1"#, match_id).fetch_optional(db).await?)
}
