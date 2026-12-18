//! Import de l'historique (#52) : rosters copiés par saison jouée, reports, litiges et propositions de créneau.
//! S'écrit dans la transaction de #51, après les matchs et avant les contrôles de comptage. Les messages d'erreur
//! ne citent ni nom ni identifiant de ligne.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use anyhow::{Context, bail};
use jiff::civil::DateTime;
use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::check::Normalized;
use crate::decisions::Decisions;
use crate::import::{Mapping, Written, excluded_teams, field, local};
use crate::legacy::LegacySnapshot;

/// Texte de la contestation reprise quand l'ancienne n'a pas de motif.
const DEFAULT_REASON: &str = "Contestation reprise de l'ancienne plateforme";
const RESOLUTION: &str = "Reprise de l'ancienne plateforme";

/// Ce que l'écriture sait et que la base ne peut pas redire : entrées écartées ou ignorées, à compter à part.
#[derive(Debug, Default)]
pub struct History {
    /// Entrées de roster non créées parce que `keep_in` désigne une autre équipe.
    pub roster_removed_by_keep_in: i64,
    /// Reports dont l'équipe n'est pas inscrite dans la saison du match (rien n'est inventé).
    pub reports_without_registration: i64,
}

/// Anciens id → nouvel uuid, pour une entité de `correspondance.csv`.
pub fn ids(mapping: &Mapping, entity: &str) -> HashMap<i64, Uuid> {
    mapping.iter().filter(|m| m.0 == entity).map(|m| (m.1, m.2)).collect()
}

/// Équipe canonique (hors exclues) → saisons où elle a au moins un match importé, quel que soit son statut.
pub fn played_seasons(s: &LegacySnapshot, d: &Decisions, n: &Normalized) -> BTreeMap<i64, BTreeSet<i64>> {
    let excluded = excluded_teams(d, n);
    let mut played: BTreeMap<i64, BTreeSet<i64>> = BTreeMap::new();
    for g in &n.games {
        let Some(se) = s.season_of_division(g.division_id) else { continue };
        for t in [g.team1, g.team2].into_iter().filter(|t| !excluded.contains(t)) {
            played.entry(t).or_default().insert(se);
        }
    }
    played
}

/// Équipe canonique que `keep_in` retient pour cet utilisateur et cette saison, s'il y a une décision.
pub fn kept_team(d: &Decisions, user: i64, season: i64) -> Option<i64> {
    field(d, &format!("roster:{user}:{season}"), "team").and_then(Value::as_i64)
}

pub async fn write(
    tx: &mut PgConnection,
    s: &LegacySnapshot,
    d: &Decisions,
    n: &Normalized,
    w: &Written,
) -> anyhow::Result<History> {
    let mut h = History::default();
    let org = w.org;
    let users = ids(&w.mapping, "user");

    // Rosters : le même roster dans chaque saison jouée ; un conflit n'est résolu que par `keep_in`.
    for (&team, seasons) in &played_seasons(s, d, n) {
        for (&(_, user), m) in n.members.range((team, i64::MIN)..=(team, i64::MAX)) {
            let user_id = *users.get(&user).context("membre de roster sans utilisateur importé")?;
            let joined: Option<DateTime> =
                m.joined_at.as_deref().map(str::parse).transpose().context("date d'arrivée illisible")?;
            for &se in seasons {
                if kept_team(d, user, se).is_some_and(|kept| kept != team) {
                    h.roster_removed_by_keep_in += 1;
                    continue;
                }
                sqlx::query!(
                    "insert into roster_entries (id, organization_id, season_id, season_team_id, user_id, is_captain, joined_at)
                     values ($1, $2, $3, $4, $5, $6, coalesce($7, now()))",
                    Uuid::new_v4(),
                    org,
                    *w.seasons.get(&se).context("saison inconnue")?,
                    *w.season_teams.get(&(se, team)).context("roster d'une équipe sans inscription")?,
                    user_id,
                    m.captain,
                    local(joined)? as _
                )
                .execute(&mut *tx)
                .await?;
            }
        }
    }

    // Statut des matchs importés : un litige est clos si le match est validé ou forfait.
    let status: HashMap<Uuid, String> = sqlx::query!(r#"select id, status::text as "status!" from matches"#)
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .map(|r| (r.id, r.status))
        .collect();
    // Un match absent de la base (perdu à l'écriture) n'a pas ses lignes liées : les contrôles de comptage le diront.
    let matches: HashMap<i64, Uuid> = ids(&w.mapping, "match").into_iter().filter(|(_, m)| status.contains_key(m)).collect();
    let games: HashMap<i64, _> = n.games.iter().map(|g| (g.id, g)).collect();

    // Reports : approuvés, rattachés à l'inscription de l'équipe dans la saison du match.
    for r in &s.reports {
        let Some(&m) = matches.get(&r.game_id) else { continue };
        let g = games.get(&r.game_id).context("report d'un match inconnu")?;
        let se = s.season_of_division(g.division_id).context("match sans saison")?;
        let canon = n.team_of.get(&r.team_id).copied().unwrap_or(r.team_id);
        let Some(&season_team) = w.season_teams.get(&(se, canon)) else {
            h.reports_without_registration += 1;
            continue;
        };
        sqlx::query!(
            "insert into postponements (id, organization_id, match_id, season_team_id, automatic, status)
             values ($1, $2, $3, $4, false, 'approved')",
            Uuid::new_v4(),
            org,
            m,
            season_team
        )
        .execute(&mut *tx)
        .await?;
    }

    // Litiges : une ligne par contestation source.
    for c in &s.contests {
        let Some(&m) = matches.get(&c.game_id) else { continue };
        let opened_by = c.submitted_by_id.and_then(|u| users.get(&u)).copied();
        let reason = c.reason.as_deref().map(str::trim).filter(|r| !r.is_empty()).unwrap_or(DEFAULT_REASON);
        let resolved = matches!(status.get(&m).map(String::as_str), Some("validated" | "forfeit"));
        sqlx::query!(
            "insert into disputes (id, organization_id, match_id, opened_by, reason, status, resolution)
             values ($1, $2, $3, $4, $5, $6::text::dispute_status, $7)",
            Uuid::new_v4(),
            org,
            m,
            opened_by,
            reason,
            if resolved { "resolved" } else { "open" },
            resolved.then_some(RESOLUTION)
        )
        .execute(&mut *tx)
        .await?;
    }

    // Propositions de créneau : le proposeur doit être un utilisateur importé.
    for p in &s.proposals {
        let Some(&m) = matches.get(&p.game_id) else { continue };
        let Some(&proposer) = users.get(&p.proposer_id) else { continue };
        let slot = match p.status.as_str() {
            "pending" => "open",
            "accepted" => "accepted",
            "rejected" | "counter" => "withdrawn",
            _ => bail!("statut de proposition de créneau inconnu"),
        };
        sqlx::query!(
            "insert into slot_proposals (id, organization_id, match_id, proposed_by, starts_at, status)
             values ($1, $2, $3, $4, $5, $6::text::slot_status)",
            Uuid::new_v4(),
            org,
            m,
            proposer,
            local(p.proposed_date)?.context("proposition sans date")? as _,
            slot
        )
        .execute(&mut *tx)
        .await?;
    }
    Ok(h)
}
