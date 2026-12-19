//! Rosters copiés par saison, reports, litiges et propositions de créneau (#52), écrits dans la transaction de
//! #51, avant ses contrôles de comptage. Seuls les matchs importés emportent leurs lignes.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use anyhow::{Context, bail};
use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::check::Normalized;
use crate::decisions::Decisions;
use crate::import::{Check, Written, excluded_teams, local};
use crate::legacy::LegacySnapshot;

const DEFAULT_REASON: &str = "Contestation reprise de l'ancienne plateforme";
const RESOLUTION: &str = "Reprise de l'ancienne plateforme";

/// Équipe canonique -> saisons où elle a au moins un match importé.
fn played(s: &LegacySnapshot, n: &Normalized) -> BTreeMap<i64, BTreeSet<i64>> {
    let mut out: BTreeMap<i64, BTreeSet<i64>> = BTreeMap::new();
    for g in &n.games {
        if let Some(se) = s.season_of_division(g.division_id) {
            out.entry(g.team1).or_default().insert(se);
            out.entry(g.team2).or_default().insert(se);
        }
    }
    out
}

/// `roster:<user>:<saison>` → `keep_in` une autre équipe que `team`.
fn kept_out(d: &Decisions, user: i64, season: i64, team: i64) -> bool {
    d.decisions
        .get(&format!("roster:{user}:{season}"))
        .filter(|x| x.action.as_deref() == Some("keep_in"))
        .is_some_and(|x| x.fields.get("team").and_then(Value::as_i64) != Some(team))
}

fn ids(w: &Written, entity: &str) -> HashMap<i64, Uuid> {
    w.mapping.iter().filter(|m| m.0 == entity).map(|m| (m.1, m.2)).collect()
}

fn slot_status(old: &str) -> anyhow::Result<&'static str> {
    Ok(match old {
        "pending" => "open",
        "accepted" => "accepted",
        "rejected" | "counter" => "withdrawn",
        _ => bail!("UNKNOWN_LEGACY_STATUS"),
    })
}

pub(crate) async fn write(
    tx: &mut PgConnection,
    s: &LegacySnapshot,
    d: &Decisions,
    n: &Normalized,
    w: &Written,
) -> anyhow::Result<()> {
    let (users, seasons) = (ids(w, "user"), ids(w, "season"));
    let played = played(s, n);

    // Le roster de l'équipe canonique (membres fusionnés, avec `discord_id`) est copié dans chaque saison jouée.
    for (&(team, user), m) in &n.members {
        for &se in played.get(&team).into_iter().flatten() {
            if kept_out(d, user, se, team) {
                continue;
            }
            let joined = m.joined_at.as_deref().map(str::parse).transpose().context("date d'arrivée illisible")?;
            sqlx::query!(
                "insert into roster_entries (organization_id, season_id, season_team_id, user_id, is_captain, joined_at)
                 values ($1, $2, $3, $4, $5, coalesce($6, now()))",
                w.org,
                seasons[&se],
                *w.season_teams.get(&(se, team)).context("roster d'une équipe non inscrite")?,
                users[&user],
                m.captain,
                local(joined)? as _
            )
            .execute(&mut *tx)
            .await?;
        }
    }

    for r in &s.reports {
        let Some(&(id, _, se)) = w.matches.get(&r.game_id) else { continue };
        let team = n.team_of.get(&r.team_id).copied().unwrap_or(r.team_id);
        sqlx::query!(
            "insert into postponements (organization_id, match_id, season_team_id, automatic, status, created_at)
             values ($1, $2, $3, false, 'approved', coalesce($4, now()))",
            w.org,
            id,
            // Vérifié avant toute écriture (`REPORT_TEAM_NOT_REGISTERED`).
            *w.season_teams.get(&(se, team)).context("REPORT_TEAM_NOT_REGISTERED")?,
            local(r.created_at)? as _
        )
        .execute(&mut *tx)
        .await?;
    }

    for c in s.results.iter().filter(|r| r.is_contest()) {
        let Some(&(id, status, _)) = w.matches.get(&c.game_id) else { continue };
        let resolved = matches!(status, "validated" | "forfeit");
        sqlx::query!(
            "insert into disputes (organization_id, match_id, opened_by, reason, status, resolution, created_at)
             values ($1, $2, $3, $4, $5::text::dispute_status, $6, coalesce($7, now()))",
            w.org,
            id,
            c.submitted_by_id.and_then(|u| users.get(&u).copied()),
            c.reason.as_deref().filter(|r| !r.trim().is_empty()).unwrap_or(DEFAULT_REASON),
            if resolved { "resolved" } else { "open" },
            resolved.then_some(RESOLUTION),
            local(c.created_at)? as _
        )
        .execute(&mut *tx)
        .await?;
    }

    for p in &s.proposals {
        let Some(&(id, _, _)) = w.matches.get(&p.game_id) else { continue };
        let Some(&by) = p.proposer_id.and_then(|u| users.get(&u)) else { continue };
        sqlx::query!(
            "insert into slot_proposals (organization_id, match_id, proposed_by, starts_at, status, created_at)
             values ($1, $2, $3, $4, $5::text::slot_status, coalesce($6, now()))",
            w.org,
            id,
            by,
            local(p.proposed_date)?.context("proposition de créneau sans date")? as _,
            slot_status(&p.status)?,
            local(p.created_at)? as _
        )
        .execute(&mut *tx)
        .await?;
    }
    Ok(())
}

/// Contrôles de #52, ajoutés à ceux de #51 ; `lignes` reçoit aussi tout ce qui n'est pas repris.
pub(crate) async fn counts(
    tx: &mut PgConnection,
    s: &LegacySnapshot,
    d: &Decisions,
    n: &Normalized,
    w: &Written,
    controles: &mut Vec<Check>,
    lignes: &mut BTreeMap<&'static str, i64>,
) -> anyhow::Result<()> {
    let db = sqlx::query!(
        r#"select (select count(*) from roster_entries) as "roster_entries!",
                  (select count(*) from postponements) as "postponements!",
                  (select count(*) from disputes) as "disputes!",
                  (select count(*) from slot_proposals) as "slot_proposals!""#
    )
    .fetch_one(&mut *tx)
    .await?;
    // Couples (équipe, utilisateur) réellement présents dans `roster_entries`.
    let in_roster: HashSet<(Uuid, Uuid)> = sqlx::query!(
        "select distinct st.team_id, r.user_id from roster_entries r join season_teams st on st.id = r.season_team_id"
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(|r| (r.team_id, r.user_id))
    .collect();

    let len = |n: usize| n as i64;
    let read = |t: &str| s.rows_read.get(t).copied().unwrap_or(0);
    let (users, teams) = (ids(w, "user"), ids(w, "team"));
    let excluded = excluded_teams(d, n);
    let played = played(s, n);

    // team_member : chaque ancienne ligne compte dans une catégorie, « copiée » vérifiée dans la base.
    let (mut copied, mut no_discord, mut team_out, mut no_season, mut keep_in) = (0, 0, 0, 0, 0);
    for m in &s.members {
        let team = n.team_of.get(&m.team_id).copied().filter(|t| !excluded.contains(t));
        match (users.get(&m.user_id), team) {
            (None, _) => no_discord += 1,
            (_, None) => team_out += 1,
            (Some(u), Some(t)) => match played.get(&t) {
                None => no_season += 1,
                Some(ss) if ss.iter().all(|&se| kept_out(d, m.user_id, se, t)) => keep_in += 1,
                Some(_) if teams.get(&m.team_id).is_some_and(|tu| in_roster.contains(&(*tu, *u))) => copied += 1,
                Some(_) => {}
            },
        }
    }

    let expected_entries: i64 = n.members.keys().map(|(t, _)| len(played.get(t).map_or(0, BTreeSet::len))).sum();
    // Entrées retirées par `keep_in` : toutes les équipes du conflit sauf celle retenue.
    let removed: i64 = d
        .decisions
        .iter()
        .filter(|(k, x)| k.starts_with("roster:") && x.action.as_deref() == Some("keep_in"))
        .filter_map(|(_, x)| x.expected.as_ref()?.get("teams")?.as_array().map(|t| len(t.len()) - 1))
        .sum();

    let gone = |g: &i64| !w.matches.contains_key(g);
    let reports_out = len(s.reports.iter().filter(|r| gone(&r.game_id)).count());
    let contests = len(s.results.iter().filter(|r| r.is_contest()).count());
    let contests_out = len(s.results.iter().filter(|r| r.is_contest() && gone(&r.game_id)).count());
    let not_contested = len(s.results.len()) - contests;
    let proposals_out = len(s.proposals.iter().filter(|p| gone(&p.game_id)).count());
    let proposer_no_discord =
        len(s.proposals.iter().filter(|p| !gone(&p.game_id) && !p.proposer_id.is_some_and(|u| users.contains_key(&u))).count());
    // Capitaine (`team.captain_user_id` d'une équipe du groupe) importé, d'une équipe canonique importée, sans ligne
    // `team_member` dans le groupe.
    let captains_outside = len(s
        .teams
        .iter()
        .filter_map(|t| Some((*n.team_of.get(&t.id)?, t.captain_user_id?)))
        .filter(|(c, u)| !excluded.contains(c) && users.contains_key(u) && !n.members.contains_key(&(*c, *u)))
        .collect::<BTreeSet<_>>()
        .len());

    let check = |controle, attendu, obtenu| Check { controle, attendu, obtenu };
    controles.extend([
        check(
            "team_member = copiés + sans discord_id + équipe exclue + sans saison jouée + retirés par keep_in",
            len(s.members.len()),
            copied + no_discord + team_out + no_season + keep_in,
        ),
        check("roster_entries = membres × saisons jouées − retirées par keep_in", expected_entries, db.roster_entries + removed),
        check("match_report = postponements + exclus avec leur match", read("match_report"), db.postponements + reports_out),
        check("contestations = disputes + exclues avec leur match", contests, db.disputes + contests_out),
        check(
            "match_result + game_result = disputes + exclues avec leur match + non contestées",
            read("match_result") + read("game_result"),
            db.disputes + contests_out + not_contested,
        ),
        check(
            "match_proposal = slot_proposals + proposeur sans discord_id + exclues avec leur match",
            read("match_proposal"),
            db.slot_proposals + proposer_no_discord + proposals_out,
        ),
    ]);
    lignes.extend([
        ("roster_entries", db.roster_entries),
        ("postponements", db.postponements),
        ("disputes", db.disputes),
        ("slot_proposals", db.slot_proposals),
        ("roster_retirees_par_keep_in", removed),
        ("capitaines_hors_team_member", captains_outside),
        ("team_member_sans_discord_id", no_discord),
        ("team_member_equipe_exclue", team_out),
        ("team_member_sans_saison_jouee", no_season),
        ("team_member_retires_par_keep_in", keep_in),
        ("reports_exclus_avec_leur_match", reports_out),
        ("contestations_exclues_avec_leur_match", contests_out),
        ("propositions_exclues_avec_leur_match", proposals_out),
        ("propositions_proposeur_sans_discord_id", proposer_no_discord),
        ("non_repris_player", read("player")),
        ("non_repris_transfer", read("transfer")),
        ("non_repris_push_subscription", read("push_subscription")),
        ("non_repris_team_stat", read("team_stat")),
        ("non_repris_resultats_non_contestes", not_contested),
    ]);
    Ok(())
}
