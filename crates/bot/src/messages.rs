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

fn builder(msg: &Message) -> serenity::CreateMessage {
    let users: Vec<serenity::UserId> = msg.users.iter().filter_map(|u| snowflake(u)).map(serenity::UserId::new).collect();
    let roles: Vec<serenity::RoleId> = msg.roles.iter().filter_map(|r| snowflake(r)).map(serenity::RoleId::new).collect();
    serenity::CreateMessage::new()
        .content(&msg.content)
        .allowed_mentions(serenity::CreateAllowedMentions::new().users(users).roles(roles))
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
