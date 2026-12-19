//! Envoi de messages Discord : seule porte vers l'API pour les annonces, mentions toujours restreintes.

use std::future::Future;
use std::sync::Arc;

use poise::serenity_prelude as serenity;

/// Limite Discord pour le contenu d'un message.
const MAX_LEN: usize = 2000;

/// Message sortant : seuls les utilisateurs et rôles listés peuvent être notifiés (jamais `@everyone`/`@here`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Message {
    pub content: String,
    pub users: Vec<String>,
    pub roles: Vec<String>,
    /// Une rangée de boutons (5 au plus), sous le message.
    pub buttons: Vec<Button>,
    /// Un menu déroulant, sous les boutons.
    pub select: Option<Select>,
}

/// Menu déroulant à choix unique (25 options au plus) ; la valeur choisie arrive dans
/// `Input.fields[interactions::SELECTED]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Select {
    pub custom_id: String,
    pub placeholder: &'static str,
    /// (valeur, libellé).
    pub options: Vec<(String, String)>,
}

/// Bouton d'un message ; `custom_id` suit les conventions de [`crate::interactions`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Button {
    pub custom_id: String,
    pub label: &'static str,
    pub style: ButtonStyle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonStyle {
    Primary,
    Secondary,
    Success,
    Danger,
}

impl Message {
    pub fn new(content: impl Into<String>) -> Self {
        Message { content: content.into().chars().take(MAX_LEN).collect(), ..Default::default() }
    }
}

pub trait Messenger: Send + Sync {
    /// Salon, fil compris ; les identifiants sont des snowflakes en texte (comme en base).
    fn post_to_channel(&self, channel_id: &str, msg: &Message) -> impl Future<Output = anyhow::Result<()>> + Send;
    fn send_dm(&self, user_id: &str, msg: &Message) -> impl Future<Output = anyhow::Result<()>> + Send;
}

/// Messages qu'on modifie ensuite (fil de match) : on garde leur identifiant.
pub trait ThreadMessenger: Messenger {
    /// Comme `post_to_channel`, renvoie l'identifiant du message.
    fn post_message(&self, channel_id: &str, msg: &Message) -> impl Future<Output = anyhow::Result<String>> + Send;
    /// Remplace les boutons d'un message du bot, et son contenu s'il n'est pas vide. Message disparu : [`UnknownMessage`].
    fn edit_message(&self, channel_id: &str, message_id: &str, msg: &Message) -> impl Future<Output = anyhow::Result<()>> + Send;
    fn pin_message(&self, channel_id: &str, message_id: &str) -> impl Future<Output = anyhow::Result<()>> + Send;
    fn unpin_message(&self, channel_id: &str, message_id: &str) -> impl Future<Output = anyhow::Result<()>> + Send;
}

/// Erreur de `edit_message` : le message n'existe plus (supprimé à la main). Les autres échecs sont passagers.
#[derive(Debug)]
pub struct UnknownMessage;

impl std::fmt::Display for UnknownMessage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("message inconnu de Discord")
    }
}

impl std::error::Error for UnknownMessage {}

/// Nom d'utilisateur (équipe, joueur, motif) inoffensif dans un message : plus de mention, de lien ni de mise en forme.
pub fn neutralize(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '@' | '<' | '#' => {
                out.push(c);
                out.push('\u{200b}');
            }
            '\\' | '*' | '_' | '~' | '|' | '`' | '>' | '[' => {
                out.push('\\');
                out.push(c);
            }
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

/// `<@id>` pour un identifiant Discord ; `None` si ce n'est pas un snowflake (jamais de texte libre dans une mention).
pub fn user_mention(id: &str) -> Option<String> {
    snowflake(id).map(|id| format!("<@{id}>"))
}

pub fn role_mention(id: &str) -> Option<String> {
    snowflake(id).map(|id| format!("<@&{id}>"))
}

fn snowflake(id: &str) -> Option<u64> {
    id.parse().ok().filter(|n| *n > 0)
}

/// Câblage serenity : volontairement sans logique.
pub struct SerenityMessenger(pub Arc<serenity::Http>);

fn allowed_mentions(msg: &Message) -> serenity::CreateAllowedMentions {
    let users: Vec<serenity::UserId> = msg.users.iter().filter_map(|u| snowflake(u)).map(serenity::UserId::new).collect();
    let roles: Vec<serenity::RoleId> = msg.roles.iter().filter_map(|r| snowflake(r)).map(serenity::RoleId::new).collect();
    serenity::CreateAllowedMentions::new().users(users).roles(roles)
}

/// Rangée de boutons serenity ; aucune rangée si la liste est vide (boutons retirés).
pub fn action_rows(buttons: &[Button]) -> Vec<serenity::CreateActionRow> {
    if buttons.is_empty() {
        return vec![];
    }
    let row = buttons
        .iter()
        .map(|b| {
            let style = match b.style {
                ButtonStyle::Primary => serenity::ButtonStyle::Primary,
                ButtonStyle::Secondary => serenity::ButtonStyle::Secondary,
                ButtonStyle::Success => serenity::ButtonStyle::Success,
                ButtonStyle::Danger => serenity::ButtonStyle::Danger,
            };
            serenity::CreateButton::new(&b.custom_id).label(b.label).style(style)
        })
        .collect();
    vec![serenity::CreateActionRow::Buttons(row)]
}

/// Boutons puis menu déroulant.
fn components(msg: &Message) -> Vec<serenity::CreateActionRow> {
    let mut rows = action_rows(&msg.buttons);
    if let Some(s) = &msg.select {
        let options = s.options.iter().map(|(value, label)| serenity::CreateSelectMenuOption::new(label, value)).collect();
        let menu = serenity::CreateSelectMenu::new(&s.custom_id, serenity::CreateSelectMenuKind::String { options });
        rows.push(serenity::CreateActionRow::SelectMenu(menu.placeholder(s.placeholder)));
    }
    rows
}

fn builder(msg: &Message) -> serenity::CreateMessage {
    let b = serenity::CreateMessage::new().content(&msg.content).allowed_mentions(allowed_mentions(msg));
    if msg.buttons.is_empty() && msg.select.is_none() { b } else { b.components(components(msg)) }
}

impl Messenger for SerenityMessenger {
    async fn post_to_channel(&self, channel_id: &str, msg: &Message) -> anyhow::Result<()> {
        serenity::ChannelId::new(channel_id.parse()?).send_message(&self.0, builder(msg)).await?;
        Ok(())
    }
    async fn send_dm(&self, user_id: &str, msg: &Message) -> anyhow::Result<()> {
        let dm = serenity::UserId::new(user_id.parse()?).create_dm_channel(&self.0).await?;
        dm.id.send_message(&self.0, builder(msg)).await?;
        Ok(())
    }
}

impl ThreadMessenger for SerenityMessenger {
    async fn post_message(&self, channel_id: &str, msg: &Message) -> anyhow::Result<String> {
        Ok(serenity::ChannelId::new(channel_id.parse()?).send_message(&self.0, builder(msg)).await?.id.to_string())
    }
    async fn edit_message(&self, channel_id: &str, message_id: &str, msg: &Message) -> anyhow::Result<()> {
        let mut b = serenity::EditMessage::new().components(components(msg)).allowed_mentions(allowed_mentions(msg));
        if !msg.content.is_empty() {
            b = b.content(&msg.content);
        }
        let id = serenity::MessageId::new(message_id.parse()?);
        match serenity::ChannelId::new(channel_id.parse()?).edit_message(&self.0, id, b).await {
            Ok(_) => Ok(()),
            // Code JSON 10008 « Unknown Message ».
            Err(serenity::Error::Http(serenity::HttpError::UnsuccessfulRequest(r))) if r.error.code == 10008 => {
                Err(UnknownMessage.into())
            }
            Err(e) => Err(e.into()),
        }
    }
    async fn pin_message(&self, channel_id: &str, message_id: &str) -> anyhow::Result<()> {
        serenity::ChannelId::new(channel_id.parse()?).pin(&self.0, serenity::MessageId::new(message_id.parse()?)).await?;
        Ok(())
    }
    async fn unpin_message(&self, channel_id: &str, message_id: &str) -> anyhow::Result<()> {
        serenity::ChannelId::new(channel_id.parse()?).unpin(&self.0, serenity::MessageId::new(message_id.parse()?)).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neutralise_mentions_liens_et_mise_en_forme() {
        let n = neutralize("@everyone <@1> <#2> **x** [a](b)\n`c`");
        assert!(!n.contains("@everyone") && !n.contains("<@") && !n.contains("<#"));
        assert!(n.contains("\\*\\*x\\*\\*") && n.contains("\\[a]") && !n.contains('\n'));
        assert_eq!(neutralize("Les Calamars"), "Les Calamars");
    }

    #[test]
    fn mentions_seulement_pour_des_snowflakes() {
        assert_eq!(user_mention("123").as_deref(), Some("<@123>"));
        assert_eq!(role_mention("456").as_deref(), Some("<@&456>"));
        assert_eq!(user_mention("@everyone"), None);
        assert_eq!(role_mention("0"), None);
    }

    #[test]
    fn contenu_borne_a_2000_caracteres() {
        assert_eq!(Message::new("é".repeat(3000)).content.chars().count(), 2000);
    }
}
