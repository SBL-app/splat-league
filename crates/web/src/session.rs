//! Cookies signés (HMAC-SHA256) : contenu JSON lisible mais infalsifiable, rotation des secrets.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::Sha256;
use uuid::Uuid;

use crate::roles::Roles;

/// Contenu du cookie de session : rien d'autre (jamais de jeton Discord).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionData {
    pub user_id: Uuid,
    pub roles: Roles,
    pub roles_checked_at: i64,
}

/// État du flux OAuth, cookie signé de courte durée.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OAuthState {
    pub state: String,
    pub code_verifier: String,
    pub return_to: Option<String>,
    pub prompt_none: bool,
}

fn mac(secret: &str, payload: &str) -> Hmac<Sha256> {
    let mut m = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC accepte toute longueur de clé");
    m.update(payload.as_bytes());
    m
}

pub fn sign<T: Serialize>(secrets: &[String], value: &T) -> String {
    let payload = B64.encode(serde_json::to_vec(value).expect("sérialisable"));
    let sig = B64.encode(mac(&secrets[0], &payload).finalize().into_bytes());
    format!("{payload}.{sig}")
}

pub fn verify<T: DeserializeOwned>(secrets: &[String], cookie: &str) -> Option<T> {
    let (payload, sig) = cookie.split_once('.')?;
    let sig = B64.decode(sig).ok()?;
    secrets.iter().find(|s| mac(s, payload).verify_slice(&sig).is_ok())?;
    serde_json::from_slice(&B64.decode(payload).ok()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_et_rotation() {
        let data = SessionData { user_id: Uuid::nil(), roles: Roles { admin: false, staff: true }, roles_checked_at: 1 };
        let old = sign(&["ancien".into()], &data);
        let secrets = vec!["nouveau".to_string(), "ancien".to_string()];
        assert_eq!(verify::<SessionData>(&secrets, &old), Some(data.clone()));
        assert_eq!(verify::<SessionData>(&["autre".into()], &old), None);
        let (payload, sig) = old.split_once('.').unwrap();
        let tampered = format!("{}x.{sig}", payload);
        assert_eq!(verify::<SessionData>(&secrets, &tampered), None);
    }
}
