//! Commandes `/inscription`, `/pseudo`, `/equipe`, `/classement` (SPEC §11).
//! Chaque commande = une fonction `(db, entrée) → Reply` testable sans Discord ; les gestionnaires poise sont minces.

use jiff::Timestamp;
use poise::serenity_prelude as serenity;
use splat_db::{Db, SeasonKind, SeasonStatus, players, standings, teams};
use uuid::Uuid;

use crate::{Context, Error, NOT_CONFIGURED};

/// Réponse prête à envoyer : embed si `title` est renseigné, texte simple sinon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub title: Option<String>,
    pub text: String,
    pub ephemeral: bool,
}

impl Reply {
    fn private(text: impl Into<String>) -> Self {
        Reply { title: None, text: text.into(), ephemeral: true }
    }
    fn embed(title: impl Into<String>, text: String, ephemeral: bool) -> Self {
        Reply { title: Some(title.into()), text, ephemeral }
    }
}

pub const INVALID_NAME: &str = "Pseudo invalide : le format attendu est `nom#1234` (1 à 10 caractères, `#`, 4 chiffres).";
pub const NO_RUNNING_SEASON: &str = "Aucune saison n'est en cours.";
pub const UNKNOWN_DIVISION: &str = "Division inconnue pour la saison en cours.";
pub const NO_DIVISION: &str = "Vous n'avez pas de division cette saison : précisez-en une avec l'option `division`.";

fn link(site_url: &str, path: &str) -> String {
    if site_url.is_empty() { String::new() } else { format!("{site_url}{path}") }
}

fn with_link(text: String, site_url: &str, path: &str, label: &str) -> String {
    let url = link(site_url, path);
    if url.is_empty() { text } else { format!("{text}\n{label} : {url}") }
}

/// `/inscription` : crée le compte, déclare le pseudo en jeu, renvoie vers le site.
pub async fn inscription_reply(
    db: &Db,
    discord_id: &str,
    discord_username: &str,
    name: &str,
    site_url: &str,
    now: Timestamp,
) -> splat_db::Result<Reply> {
    let Some(name) = players::normalize_in_game_name(name) else { return Ok(Reply::private(INVALID_NAME)) };
    let user = standings::upsert_discord_user(db, discord_id, discord_username).await?;
    if let Some(current) = players::current_in_game_name(&mut *db.acquire().await?, user, now).await? {
        return Ok(Reply::private(format!(
            "Vous êtes déjà inscrit avec le pseudo **{current}**. Utilisez `/pseudo` pour le changer."
        )));
    }
    players::declare_in_game_name(db, user, &name, now).await?;
    let text = format!(
        "Inscription enregistrée, pseudo en jeu : **{name}**.\nCréez une équipe ou rejoignez une invitation depuis le site."
    );
    Ok(Reply::private(with_link(text, site_url, "", "Site")))
}

/// `/pseudo` : change le pseudo en jeu (historique daté).
pub async fn pseudo_reply(
    db: &Db,
    discord_id: &str,
    discord_username: &str,
    name: &str,
    now: Timestamp,
) -> splat_db::Result<Reply> {
    let Some(name) = players::normalize_in_game_name(name) else { return Ok(Reply::private(INVALID_NAME)) };
    let user = standings::upsert_discord_user(db, discord_id, discord_username).await?;
    let changed = players::declare_in_game_name(db, user, &name, now).await?;
    Ok(Reply::private(if changed {
        format!("Pseudo en jeu mis à jour : **{name}**.")
    } else {
        format!("Votre pseudo en jeu est déjà **{name}**.")
    }))
}

/// `/equipe` : équipes du joueur (saisons en inscription ou en cours) avec leur effectif.
pub async fn equipe_reply(db: &Db, guild_id: &str, discord_id: &str, site_url: &str) -> splat_db::Result<Reply> {
    let Some(org) = standings::organization_by_guild_id(db, guild_id).await? else { return Ok(Reply::private(NOT_CONFIGURED)) };
    let mine = match players::user_id_by_discord_id(db, discord_id).await? {
        Some(user) => teams::my_teams(db, user, org.id).await?.0,
        None => vec![],
    };
    if mine.is_empty() {
        let text =
            "Vous n'avez pas d'équipe pour la saison en cours ou en inscription. Créez ou rejoignez-en une depuis le site."
                .to_string();
        return Ok(Reply::private(with_link(text, site_url, "", "Site")));
    }
    let mut sections = vec![];
    for t in &mine {
        let roster = teams::team_roster(db, t.season_team_id).await?;
        let division = roster.division.as_ref().map_or("sans division".to_string(), |d| d.name.clone());
        let mut s = format!("**{}** — {} ({}), {division}\n", roster.team_name, t.season_name, t.season_status.label());
        let captains: Vec<_> = roster.members.iter().filter(|m| m.is_captain).map(member_label).collect();
        s += &format!("Capitaine(s) : {}\nMembres :\n", captains.join(", "));
        for m in &roster.members {
            s += &format!("- {}{}\n", member_label(m), if m.is_captain { " (capitaine)" } else { "" });
        }
        sections.push(s);
    }
    let text = with_link(sections.join("\n"), site_url, "", "Site");
    Ok(Reply::embed("Votre équipe", text, true))
}

fn member_label(m: &teams::RosterMember) -> String {
    match &m.in_game_name {
        Some(n) => format!("{n} ({})", m.discord_username),
        None => m.discord_username.clone(),
    }
}

/// Nom d'équipe sûr dans un bloc de code : backticks remplacés, retours à la ligne et caractères de contrôle en espaces.
fn sanitize_name(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c == '`' {
                '\''
            } else if c.is_control() {
                ' '
            } else {
                c
            }
        })
        .collect()
}

/// Bloc de code à colonnes alignées : rang, équipe, J, V, D, points, différence de manches.
pub(crate) fn standings_table(rows: &[standings::StandingLine]) -> String {
    let names: Vec<String> = rows.iter().map(|r| sanitize_name(&r.team_name)).collect();
    let width = names.iter().map(|n| n.chars().count()).max().unwrap_or(0).clamp(6, 16);
    let mut out = format!("```\n{:>2} {:<width$} {:>2} {:>2} {:>2} {:>3} {:>4}\n", "#", "Équipe", "J", "V", "D", "Pts", "Diff");
    for (r, name) in rows.iter().zip(&names) {
        let name: String = name.chars().take(width).collect();
        let (s, diff) = (&r.row, format!("{:+}", r.row.game_diff));
        out += &format!("{:>2} {name:<width$} {:>2} {:>2} {:>2} {:>3} {diff:>4}\n", s.rank, s.played, s.wins, s.losses, s.points);
    }
    out + "```"
}

/// Tableau d'une division ; une fois les playoffs commencés, précise d'où viennent les rangs et les autres colonnes.
pub(crate) fn standings_text(st: &standings::DivisionStandings) -> String {
    let table = standings_table(&st.rows);
    if st.outcomes.is_empty() { table } else { table + "Rangs : playoffs. J, V, D, points et différence : phase régulière." }
}

/// Un tournoi en cours ne masque pas la saison : son classement est sur sa page.
fn is_running_season(s: &standings::SeasonWithDivisions) -> bool {
    s.kind == SeasonKind::Season && s.status == SeasonStatus::Running
}

/// `/classement [division]` : publique. Sans option, division de l'équipe du joueur (saison en cours).
pub async fn classement_reply(
    db: &Db,
    guild_id: &str,
    discord_id: &str,
    division: Option<&str>,
    site_url: &str,
) -> splat_db::Result<Reply> {
    let Some(org) = standings::organization_by_guild_id(db, guild_id).await? else { return Ok(Reply::private(NOT_CONFIGURED)) };
    let seasons = standings::list_seasons_with_divisions(db, org.id).await?;
    let Some(season) = seasons.iter().find(|s| is_running_season(s)) else {
        return Ok(Reply::private(NO_RUNNING_SEASON));
    };
    let division_id = match division {
        Some(raw) => match raw.parse::<Uuid>().ok().filter(|id| season.divisions.iter().any(|d| d.id == *id)) {
            Some(id) => id,
            None => return Ok(Reply::private(UNKNOWN_DIVISION)),
        },
        None => match own_division(db, org.id, discord_id, season.id).await? {
            Some(id) => id,
            None => return Ok(Reply::private(NO_DIVISION)),
        },
    };
    let Some(st) = standings::division_standings(db, division_id).await? else { return Ok(Reply::private(UNKNOWN_DIVISION)) };
    let text = with_link(standings_text(&st), site_url, &format!("/divisions/{division_id}"), "Page de la division");
    Ok(Reply::embed(format!("Classement — {} ({})", st.division.name, st.division.season_name), text, false))
}

async fn own_division(db: &Db, org: Uuid, discord_id: &str, season: Uuid) -> splat_db::Result<Option<Uuid>> {
    let Some(user) = players::user_id_by_discord_id(db, discord_id).await? else { return Ok(None) };
    for t in teams::my_teams(db, user, org).await?.0.into_iter().filter(|t| t.season_id == season) {
        if let Some(d) = teams::team_roster(db, t.season_team_id).await?.division {
            return Ok(Some(d.id));
        }
    }
    Ok(None)
}

/// Autocomplétion : divisions de la saison en cours dont le nom contient `partial` (insensible à la casse), 25 max.
/// Renvoie `(libellé, valeur = id)`.
pub async fn division_choices(db: &Db, guild_id: &str, partial: &str) -> splat_db::Result<Vec<(String, String)>> {
    let Some(org) = standings::organization_by_guild_id(db, guild_id).await? else { return Ok(vec![]) };
    let seasons = standings::list_seasons_with_divisions(db, org.id).await?;
    let needle = partial.trim().to_lowercase();
    Ok(seasons
        .into_iter()
        .find(is_running_season)
        .map(|s| s.divisions)
        .unwrap_or_default()
        .into_iter()
        .filter(|d| d.name.to_lowercase().contains(&needle))
        .take(25)
        .map(|d| (d.name, d.id.to_string()))
        .collect())
}

async fn send(ctx: Context<'_>, reply: Reply) -> Result<(), Error> {
    let mut r = poise::CreateReply::default().ephemeral(reply.ephemeral);
    r = match reply.title {
        Some(title) => r.embed(serenity::CreateEmbed::new().title(title).description(reply.text)),
        None => r.content(reply.text),
    };
    ctx.send(r).await?;
    Ok(())
}

/// S'inscrire : déclare son pseudo en jeu et obtenir le lien du site
#[poise::command(slash_command, guild_only)]
pub async fn inscription(ctx: Context<'_>, #[description = "Pseudo en jeu (nom#1234)"] pseudo: String) -> Result<(), Error> {
    let (db, a) = (&ctx.data().db, ctx.author());
    let reply = inscription_reply(db, &a.id.to_string(), &a.name, &pseudo, &ctx.data().site_url, Timestamp::now()).await?;
    send(ctx, reply).await
}

/// Changer son pseudo en jeu
#[poise::command(slash_command, guild_only)]
pub async fn pseudo(ctx: Context<'_>, #[description = "Nouveau pseudo en jeu (nom#1234)"] nouveau: String) -> Result<(), Error> {
    let a = ctx.author();
    send(ctx, pseudo_reply(&ctx.data().db, &a.id.to_string(), &a.name, &nouveau, Timestamp::now()).await?).await
}

/// Voir son équipe (saison en cours ou en inscription)
#[poise::command(slash_command, guild_only)]
pub async fn equipe(ctx: Context<'_>) -> Result<(), Error> {
    let guild = ctx.guild_id().map(|g| g.to_string()).unwrap_or_default();
    let data = ctx.data();
    send(ctx, equipe_reply(&data.db, &guild, &ctx.author().id.to_string(), &data.site_url).await?).await
}

async fn autocomplete_division(ctx: Context<'_>, partial: &str) -> serenity::CreateAutocompleteResponse {
    let guild = ctx.guild_id().map(|g| g.to_string()).unwrap_or_default();
    match division_choices(&ctx.data().db, &guild, partial).await {
        Ok(v) => v.into_iter().fold(serenity::CreateAutocompleteResponse::new(), |r, (name, id)| r.add_string_choice(name, id)),
        Err(e) => {
            tracing::warn!("autocomplétion des divisions : {e}");
            serenity::CreateAutocompleteResponse::new()
        }
    }
}

/// Classement d'une division de la saison en cours (la vôtre par défaut)
#[poise::command(slash_command, guild_only)]
pub async fn classement(
    ctx: Context<'_>,
    #[description = "Division (par défaut : celle de votre équipe)"]
    #[autocomplete = "autocomplete_division"]
    division: Option<String>,
) -> Result<(), Error> {
    let guild = ctx.guild_id().map(|g| g.to_string()).unwrap_or_default();
    let data = ctx.data();
    send(ctx, classement_reply(&data.db, &guild, &ctx.author().id.to_string(), division.as_deref(), &data.site_url).await?).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use splat_core::standings::StandingRow;

    #[test]
    fn nom_d_equipe_ne_sort_pas_du_bloc_de_code() {
        let line = |name: &str| standings::StandingLine {
            team_name: name.into(),
            team_id: Uuid::nil(),
            historical: None,
            row: StandingRow {
                team_id: Uuid::nil(),
                played: 1,
                wins: 1,
                losses: 0,
                points: 3,
                games_won: 4,
                games_lost: 0,
                game_diff: 4,
                rank: 1,
                tied_needs_staff: false,
            },
        };
        let table = standings_table(&[line("a```\n[x](http://evil)"), line("ok")]);
        assert_eq!(table.matches("```").count(), 2, "{table}");
        assert_eq!(table.lines().count(), 5, "{table}");
    }

    #[test]
    fn colonnes_alignees_avec_un_nom_long() {
        let line = |name: &str, rank| standings::StandingLine {
            team_name: name.into(),
            team_id: Uuid::nil(),
            historical: None,
            row: StandingRow {
                team_id: Uuid::nil(),
                played: 12,
                wins: 10,
                losses: 2,
                points: 30,
                games_won: 40,
                games_lost: 8,
                game_diff: -12,
                rank,
                tied_needs_staff: false,
            },
        };
        let table = standings_table(&[line("Les Calamars Intergalactiques Unis", 1), line("Ok", 2)]);
        let widths: Vec<usize> = table.lines().filter(|l| *l != "```").map(|l| l.chars().count()).collect();
        assert!(widths.windows(2).all(|w| w[0] == w[1]), "{table}");
        assert!(table.contains("Les Calamars Int ") && !table.contains("Unis"), "{table}");
    }
}
