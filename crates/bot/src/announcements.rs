//! Annonces de résultats et notifications staff (SPEC §3, §5, §11) : un gestionnaire par événement de la file.
//!
//! Chaque gestionnaire relit l'état en base (le payload ne porte que des identifiants) : un rejeu renvoie le même
//! message d'après l'état courant. Un crash entre l'envoi et `processed_at` peut donc dupliquer un message, jamais le perdre.

use std::sync::Arc;

use anyhow::{Context as _, bail};
use splat_db::bot_events::BotEventRow;
use splat_db::notices::{self, MatchNotice};
use splat_db::{Db, MatchStatus, RosterMoveKind, WeekKind};
use uuid::Uuid;

use crate::events::Registry;
use crate::messages::{Message, Messenger, neutralize, role_mention, user_mention};

/// Tout ce que les gestionnaires partagent.
pub struct Env<M> {
    pub db: Db,
    pub discord: M,
    /// `SITE_URL`, vide si non configurée : les messages omettent alors les liens.
    pub site_url: String,
}

impl<M> Env<M> {
    pub(crate) fn link(&self, path: &str) -> Option<String> {
        (!self.site_url.is_empty()).then(|| format!("{}{path}", self.site_url))
    }
}

pub(crate) fn payload_id(ev: &BotEventRow, key: &str) -> anyhow::Result<Uuid> {
    let v = ev.payload.get(key).and_then(|v| v.as_str()).with_context(|| format!("payload sans {key}"))?;
    Ok(v.parse()?)
}

fn week_label(index: i32, kind: WeekKind) -> String {
    if kind == WeekKind::Catchup { "rattrapage".into() } else { format!("semaine {index}") }
}

fn versus(n: &MatchNotice) -> String {
    format!("**{}** – **{}**", neutralize(&n.team_a), neutralize(&n.team_b))
}

/// Message dans le salon staff : mention des référents de la division, à défaut du rôle staff, avec le lien vers la file.
/// Sans `staff_channel_id`, erreur claire (l'événement échoue et reste visible au diagnostic).
pub async fn notify_staff<M: Messenger>(env: &Env<M>, org: Uuid, division: Option<Uuid>, text: &str) -> anyhow::Result<()> {
    let path = division.map_or("/admin/a-traiter".into(), |d| format!("/admin/a-traiter?division={d}"));
    notify_staff_at(env, org, division, text, &path).await
}

/// Comme [`notify_staff`], avec un autre lien que la file « À traiter ».
pub async fn notify_staff_at<M: Messenger>(
    env: &Env<M>,
    org: Uuid,
    division: Option<Uuid>,
    text: &str,
    path: &str,
) -> anyhow::Result<()> {
    let target = notices::staff_target(&env.db, org, division).await?;
    let Some(channel) = target.channel_id else {
        bail!("salon staff non configuré (organisation > salon staff) : notification impossible");
    };
    // Référents d'abord ; à défaut le rôle staff. Jamais autre chose que des snowflakes dans les mentions.
    let users: Vec<String> = target.referents.into_iter().filter(|r| user_mention(r).is_some()).collect();
    let roles: Vec<String> =
        if users.is_empty() { target.role_id.filter(|r| role_mention(r).is_some()).into_iter().collect() } else { vec![] };
    let mentions: Vec<String> =
        users.iter().filter_map(|u| user_mention(u)).chain(roles.iter().filter_map(|r| role_mention(r))).collect();
    let mut content = format!("{} {text}", mentions.join(" "));
    if let Some(url) = env.link(path) {
        content += &format!("\nÀ traiter : {url}");
    }
    let msg = Message { users, roles, ..Message::new(content.trim_start()) };
    env.discord.post_to_channel(&channel, &msg).await
}

/// `match.result_final` : annonce dans `#résultats` de la division.
pub async fn handle_result_final<M: Messenger>(env: &Env<M>, ev: &BotEventRow) -> anyhow::Result<()> {
    let match_id = payload_id(ev, "match_id")?;
    let corrected = ev.payload.get("corrected").and_then(|v| v.as_bool()).unwrap_or(false);
    let Some(n) = notices::match_notice(&env.db, match_id).await? else { return Ok(()) };
    // Le match a pu quitter l'état final depuis (nouvelle décision en attente) : rien à annoncer.
    if !matches!(n.status, MatchStatus::Validated | MatchStatus::Forfeit) {
        return Ok(());
    }
    let Some(channel) = &n.results_channel_id else { bail!("la division n'a pas de salon #résultats") };
    let body = match (&n.forfeit_team, n.score) {
        (Some(loser), _) => format!("{} : forfait de **{}**", versus(&n), neutralize(loser)),
        (None, Some(s)) => format!("**{}** {} – {} **{}**", neutralize(&n.team_a), s.a, s.b, neutralize(&n.team_b)),
        (None, None) => bail!("match {match_id} sans score"),
    };
    let mut content =
        format!("{}{body} ({})", if corrected { "Résultat corrigé : " } else { "" }, week_label(n.week_index, n.week_kind));
    if let Some(url) = env.link(&format!("/matchs/{match_id}")) {
        content += &format!("\n{url}");
    }
    env.discord.post_to_channel(channel, &Message::new(content)).await
}

pub async fn handle_move_pending(env: &Env<impl Messenger>, ev: &BotEventRow) -> anyhow::Result<()> {
    let Some(n) = notices::move_notice(&env.db, payload_id(ev, "move_id")?).await? else { return Ok(()) };
    let name = |t: &Option<String>| neutralize(t.as_deref().unwrap_or("?"));
    let what = match n.kind {
        RosterMoveKind::Add => format!("ajout à **{}**", name(&n.to_team)),
        RosterMoveKind::Transfer => format!("transfert de **{}** vers **{}**", name(&n.from_team), name(&n.to_team)),
        RosterMoveKind::Leave => format!("départ de **{}**", name(&n.from_team)),
    };
    notify_staff(env, n.organization_id, n.division_id, &format!("Mouvement à valider : **{}**, {what}.", neutralize(&n.player)))
        .await
}

pub async fn handle_postponement_pending(env: &Env<impl Messenger>, ev: &BotEventRow) -> anyhow::Result<()> {
    let Some(n) = notices::postponement_notice(&env.db, payload_id(ev, "postponement_id")?).await? else { return Ok(()) };
    let text = format!(
        "Report à valider : **{}** demande de reporter {} – {} ({}).",
        neutralize(&n.requester),
        neutralize(&n.team_a),
        neutralize(&n.team_b),
        week_label(n.week_index, WeekKind::Regular)
    );
    notify_staff(env, n.organization_id, Some(n.division_id), &text).await
}

pub async fn handle_dispute_opened(env: &Env<impl Messenger>, ev: &BotEventRow) -> anyhow::Result<()> {
    let Some(n) = notices::match_notice(&env.db, payload_id(ev, "match_id")?).await? else { return Ok(()) };
    let reason = notices::dispute_reason(&env.db, payload_id(ev, "dispute_id")?).await?.unwrap_or_default();
    let reason: String = neutralize(&reason).chars().take(500).collect();
    let text = format!("Litige ouvert sur {} ({}) : {reason}", versus(&n), week_label(n.week_index, n.week_kind));
    notify_staff(env, n.organization_id, Some(n.division_id), &text).await
}

/// Raison d'une décision staff à l'échéance (`match.staff_decision`, `match.deadline_applied`), en clair.
pub(crate) fn staff_reason(code: Option<&str>) -> &'static str {
    match code {
        Some("both_over_quota") => "les deux équipes ont épuisé leurs reports",
        Some("scheduled_not_played") => "match planifié mais non joué",
        Some("catchup_not_played") => "match de rattrapage non joué",
        Some("playoff_not_played") => "match de playoffs non joué",
        _ => "décision nécessaire",
    }
}

pub async fn handle_staff_decision(env: &Env<impl Messenger>, ev: &BotEventRow) -> anyhow::Result<()> {
    let Some(n) = notices::match_notice(&env.db, payload_id(ev, "match_id")?).await? else { return Ok(()) };
    let reason = staff_reason(ev.payload.get("reason").and_then(|v| v.as_str()));
    let text = format!("Décision du staff requise sur {} ({}) : {reason}.", versus(&n), week_label(n.week_index, n.week_kind));
    notify_staff(env, n.organization_id, Some(n.division_id), &text).await
}

/// `move.approved` (transfert) : l'équipe quittée est prévenue dans son fil le plus récent, sinon en message privé à ses
/// capitaines (un message privé refusé est journalisé, pas réessayé : il ne bloquerait que les autres capitaines).
pub async fn handle_move_approved<M: Messenger>(env: &Env<M>, ev: &BotEventRow) -> anyhow::Result<()> {
    let Some(n) = notices::move_notice(&env.db, payload_id(ev, "move_id")?).await? else { return Ok(()) };
    let (Some(from), Some(from_team)) = (n.from_season_team_id, &n.from_team) else { return Ok(()) };
    let to = n.to_team.as_deref().map(|t| format!(" pour **{}**", neutralize(t))).unwrap_or_default();
    let msg = Message::new(format!(
        "**{}** a quitté **{}**{to} : transfert validé par le staff.",
        neutralize(&n.player),
        neutralize(from_team)
    ));
    let target = notices::team_target(&env.db, from).await?;
    if let Some(thread) = target.thread_id {
        match env.discord.post_to_channel(&thread, &msg).await {
            Ok(()) => return Ok(()),
            // Fil supprimé, archivé ou inaccessible : repli sur les messages privés.
            Err(e) => tracing::warn!("fil {thread} inaccessible, repli en message privé : {e:#}"),
        }
    }
    for captain in &target.captains {
        if let Err(e) = env.discord.send_dm(captain, &msg).await {
            tracing::warn!("message privé au capitaine {captain} impossible : {e:#}");
        }
    }
    Ok(())
}

/// `season.tie_detected` : égalité persistante à la clôture, lien vers l'écran de clôture de la saison.
pub async fn handle_tie_detected(env: &Env<impl Messenger>, ev: &BotEventRow) -> anyhow::Result<()> {
    let division = payload_id(ev, "division_id")?;
    let ids: Vec<Uuid> = ev
        .payload
        .get("team_ids")
        .and_then(|v| v.as_array())
        .context("payload sans team_ids")?
        .iter()
        .filter_map(|v| v.as_str()?.parse().ok())
        .collect();
    let Some(st) = splat_db::standings::division_standings(&env.db, division).await? else { return Ok(()) };
    let teams: Vec<String> =
        st.rows.iter().filter(|l| ids.contains(&l.row.team_id)).map(|l| format!("**{}**", neutralize(&l.team_name))).collect();
    // Équipes disparues ou payload sans id lisible : rien d'utile à dire au staff.
    if teams.is_empty() {
        tracing::warn!("événement {} : aucune équipe lisible, pas de notification", ev.id);
        return Ok(());
    }
    let text = format!("Égalité persistante en **{}** : {}. Départage à créer.", neutralize(&st.division.name), teams.join(", "));
    let path = format!("/admin/saisons/{}/cloture", st.division.season_id);
    notify_staff_at(env, ev.organization_id, Some(division), &text, &path).await
}

/// Prévient des capitaines : dans `thread` (mentionnés) s'il existe et répond, sinon en message privé. Jamais fatal
/// (échecs journalisés) : à appeler après l'envoi au staff, seul rejouable, pour ne pas doubler leurs messages.
/// Renvoie `true` si au moins un message est parti.
pub(crate) async fn notify_captains<M: Messenger>(env: &Env<M>, thread: Option<&str>, captains: &[String], text: &str) -> bool {
    let captains: Vec<String> = captains.iter().filter(|c| user_mention(c).is_some()).cloned().collect();
    if let Some(thread) = thread {
        let mentions: Vec<String> = captains.iter().filter_map(|c| user_mention(c)).collect();
        let msg = Message { users: captains.clone(), ..Message::new(format!("{} {text}", mentions.join(" ")).trim_start()) };
        match env.discord.post_to_channel(thread, &msg).await {
            Ok(()) => return true,
            Err(e) => tracing::warn!("fil {thread} inaccessible, repli en message privé : {e:#}"),
        }
    }
    let mut sent = false;
    for captain in &captains {
        match env.discord.send_dm(captain, &Message::new(text)).await {
            Ok(()) => sent = true,
            Err(e) => tracing::warn!("message privé au capitaine {captain} impossible : {e:#}"),
        }
    }
    sent
}

/// `match.import_divergent` `{match_id, manual: {a, b}}` : l'import SplatNet a validé un score différent de celui saisi
/// à la main. Le staff, puis les capitaines des deux équipes dans le fil privé du match (à défaut en message privé).
pub async fn handle_import_divergent<M: Messenger>(env: &Env<M>, ev: &BotEventRow) -> anyhow::Result<()> {
    let match_id = payload_id(ev, "match_id")?;
    let Some(n) = notices::match_notice(&env.db, match_id).await? else { return Ok(()) };
    let Some(t) = splat_db::week_start::match_thread(&env.db, match_id).await? else { return Ok(()) };
    let manual = |k: &str| ev.payload.pointer(&format!("/manual/{k}")).and_then(|v| v.as_i64());
    let imported = n.score.map(|s| format!(" {} – {}", s.a, s.b)).unwrap_or_default();
    let typed = match (manual("a"), manual("b")) {
        (Some(a), Some(b)) => format!(" ({a} – {b})"),
        _ => String::new(),
    };
    let text = format!(
        "Score importé de SplatNet différent du score saisi{typed} : l'import fait foi. Résultat retenu : **{}**{imported} **{}** ({}).",
        neutralize(&n.team_a),
        neutralize(&n.team_b),
        week_label(n.week_index, n.week_kind)
    );
    let mut captains = notices::team_target(&env.db, t.team_a_id).await?.captains;
    captains.extend(notices::team_target(&env.db, t.team_b_id).await?.captains);
    notify_staff_at(env, n.organization_id, Some(n.division_id), &text, &format!("/matchs/{match_id}")).await?;
    notify_captains(env, t.thread_id.as_deref(), &captains, &text).await;
    Ok(())
}

/// `team.no_nintendo_link` `{season_team_id}` : plus aucun joueur de l'équipe n'est lié à Nintendo. Le staff, puis les
/// capitaines en message privé. Rien si un joueur s'est lié depuis.
pub async fn handle_team_no_link<M: Messenger>(env: &Env<M>, ev: &BotEventRow) -> anyhow::Result<()> {
    let team = payload_id(ev, "season_team_id")?;
    let Some(n) = notices::team_notice(&env.db, team).await? else { return Ok(()) };
    if splat_db::nintendo::teams_without_link(&env.db, &[team]).await?.is_empty() {
        return Ok(());
    }
    let name = neutralize(&n.name);
    let captains = notices::team_target(&env.db, team).await?.captains;
    let staff = format!("Plus aucun joueur de **{name}** n'est lié à Nintendo : import automatique impossible pour ses matchs.");
    notify_staff(env, n.organization_id, n.division_id, &staff).await?;
    let text = format!(
        "Plus aucun joueur de **{name}** n'a lié son compte Nintendo : l'import automatique des résultats ne fonctionnera \
         plus pour vos matchs. Un joueur peut lier son compte depuis le site."
    );
    notify_captains(env, None, &captains, &text).await;
    Ok(())
}

/// `preseason.draft_ready` `{season_id, week, matches, warnings, retry?}` : brouillon des matchs proposés à relire et publier.
/// Vide (`matches` = 0), il n'a pas pu être généré : `warnings` en donne la raison
/// (`retry` : le bot réessaie de lui-même).
pub async fn handle_draft_ready(env: &Env<impl Messenger>, ev: &BotEventRow) -> anyhow::Result<()> {
    let season = payload_id(ev, "season_id")?;
    let number = |k: &str| ev.payload.get(k).and_then(|v| v.as_i64()).with_context(|| format!("payload sans {k}"));
    let (week, matches) = (number("week")?, number("matches")?);
    let warnings = ev.payload.get("warnings").and_then(|v| v.as_array()).context("payload sans warnings")?;
    let retry = ev.payload.get("retry").and_then(|v| v.as_bool()).unwrap_or(false);
    let mut text = if retry {
        format!(
            "Pré-saison, semaine {week} : brouillon impossible à générer. Il le sera automatiquement une fois le problème corrigé."
        )
    } else if matches == 0 {
        format!("Pré-saison, semaine {week} : aucun match proposé, brouillon à générer depuis le site.")
    } else {
        format!("Pré-saison, semaine {week} : brouillon de {matches} match(s) à relire puis publier.")
    };
    push_list(&mut text, warnings.iter().map(|w| neutralize(w.as_str().unwrap_or_default())), "avertissement(s)");
    notify_staff_at(env, ev.organization_id, None, &text, &format!("/admin/saisons/{season}/pre-saison")).await
}

/// `preseason.matches_not_played` `{season_id, match_ids}` : matchs de pré-saison non joués à l'échéance, en un seul message.
/// Rien si le staff les a tous traités depuis.
pub async fn handle_not_played(env: &Env<impl Messenger>, ev: &BotEventRow) -> anyhow::Result<()> {
    let season = payload_id(ev, "season_id")?;
    let ids = ev.payload.get("match_ids").and_then(|v| v.as_array()).context("payload sans match_ids")?;
    let ids = ids.iter().map(|v| v.as_str().unwrap_or_default().parse()).collect::<Result<Vec<Uuid>, _>>()?;
    let matches = notices::not_played_notices(&env.db, &ids).await?;
    if matches.is_empty() {
        return Ok(());
    }
    let mut text = format!("Pré-saison : {} match(s) non joué(s) à l'échéance, sans forfait ni sanction.", matches.len());
    let lines = matches.iter().map(|m| {
        let when = if m.free { "match libre".into() } else { format!("semaine {}", m.week_index) };
        format!("**{}** – **{}** ({when})", neutralize(&m.team_a), neutralize(&m.team_b))
    });
    push_list(&mut text, lines, "match(s)");
    notify_staff_at(env, ev.organization_id, None, &text, &format!("/admin/saisons/{season}/pre-saison")).await
}

/// Ajoute une ligne par élément, coupée par « et N autre(s) … » avant la limite Discord (2 000 caractères, lien et
/// mentions compris).
fn push_list(text: &mut String, items: impl ExactSizeIterator<Item = String>, what: &str) {
    let total = items.len();
    for (i, item) in items.enumerate() {
        let line = format!("\n- {item}");
        if text.chars().count() + line.chars().count() > 1500 {
            *text += &format!("\n- et {} autre(s) {what}", total - i);
            break;
        }
        *text += &line;
    }
}

macro_rules! register_all {
    ($registry:expr, $env:expr, $( $kind:literal => $handler:path ),+ $(,)?) => {$(
        let env = $env.clone();
        $registry.insert(
            $kind,
            Box::new(move |ev| {
                let env = env.clone();
                Box::pin(async move { $handler(&env, &ev).await })
            }),
        );
    )+};
}
pub(crate) use register_all;

/// Enregistre les gestionnaires dans le registre de la file d'événements.
pub fn register<M: Messenger + 'static>(registry: &mut Registry, env: Arc<Env<M>>) {
    register_all!(registry, env,
        "match.result_final" => handle_result_final,
        "move.pending_staff" => handle_move_pending,
        "postponement.pending_staff" => handle_postponement_pending,
        "dispute.opened" => handle_dispute_opened,
        "match.staff_decision" => handle_staff_decision,
        "move.approved" => handle_move_approved,
        "season.tie_detected" => handle_tie_detected,
        "match.import_divergent" => handle_import_divergent,
        "team.no_nintendo_link" => handle_team_no_link,
        "preseason.draft_ready" => handle_draft_ready,
        "preseason.matches_not_played" => handle_not_played,
    );
}
