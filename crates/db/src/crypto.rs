//! Chiffrement au repos des jetons Nintendo : AES-256-GCM, clé de 32 octets hors base.
//! Format `iv.tag.chiffré` en base64 (compatible avec les jetons écrits par l'ancienne version TS).

use aes_gcm::aead::{Aead, AeadCore, KeyInit, OsRng};
use aes_gcm::{Aes256Gcm, Key, Nonce};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;

use crate::{Error, Result};

const TAG_LEN: usize = 16;

fn cipher(key: &[u8]) -> Result<Aes256Gcm> {
    if key.len() != 32 {
        return Err(Error::Crypto);
    }
    Ok(Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key)))
}

pub fn encrypt_token(key: &[u8], plaintext: &str) -> Result<String> {
    let cipher = cipher(key)?;
    let iv = Aes256Gcm::generate_nonce(&mut OsRng);
    let mut sealed = cipher.encrypt(&iv, plaintext.as_bytes()).map_err(|_| Error::Crypto)?;
    // aes-gcm ajoute le tag à la fin ; le format stocké le place entre l'IV et le chiffré.
    let tag = sealed.split_off(sealed.len() - TAG_LEN);
    Ok([iv.as_slice(), &tag, &sealed].map(|b| B64.encode(b)).join("."))
}

/// Erreur si la clé est mauvaise ou le jeton altéré (tag GCM).
pub fn decrypt_token(key: &[u8], sealed: &str) -> Result<String> {
    let cipher = cipher(key)?;
    let parts: Vec<Vec<u8>> = sealed.split('.').map(|p| B64.decode(p)).collect::<Result<_, _>>().map_err(|_| Error::Crypto)?;
    let [iv, tag, data] = parts.as_slice() else { return Err(Error::Crypto) };
    if iv.len() != 12 || tag.len() != TAG_LEN {
        return Err(Error::Crypto);
    }
    let mut buf = data.clone();
    buf.extend_from_slice(tag);
    let plain = cipher.decrypt(Nonce::from_slice(iv), buf.as_slice()).map_err(|_| Error::Crypto)?;
    String::from_utf8(plain).map_err(|_| Error::Crypto)
}

/// Clé lue depuis une variable d'environnement : 32 octets encodés en base64 ou en hexadécimal.
pub fn parse_key(raw: &str) -> Result<Vec<u8>> {
    let raw = raw.trim();
    let key = if raw.len() == 64 && raw.chars().all(|c| c.is_ascii_hexdigit()) {
        (0..32).map(|i| u8::from_str_radix(&raw[2 * i..2 * i + 2], 16)).collect::<Result<_, _>>().map_err(|_| Error::Crypto)?
    } else {
        B64.decode(raw).map_err(|_| Error::Crypto)?
    };
    if key.len() != 32 {
        return Err(Error::Crypto);
    }
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> Vec<u8> {
        Aes256Gcm::generate_key(&mut OsRng).to_vec()
    }

    #[test]
    fn aller_retour() {
        let k = key();
        let sealed = encrypt_token(&k, "session-token-secret").unwrap();
        assert!(!sealed.contains("session-token-secret"));
        assert_ne!(encrypt_token(&k, "session-token-secret").unwrap(), sealed);
        assert_eq!(decrypt_token(&k, &sealed).unwrap(), "session-token-secret");
    }

    #[test]
    fn refus() {
        let sealed = encrypt_token(&key(), "session-token-secret").unwrap();
        assert!(decrypt_token(&key(), &sealed).is_err());
        assert!(encrypt_token(&[0u8; 16], "x").is_err());
        assert!(decrypt_token(&key(), "pas.un.jeton").is_err());
    }

    #[test]
    fn format_iv_tag_chiffre() {
        // Même découpage que l'ancienne implémentation Node : IV 12 octets, tag 16 octets, chiffré.
        let k = [0u8; 32];
        let sealed = encrypt_token(&k, "abc").unwrap();
        let parts: Vec<_> = sealed.split('.').collect();
        assert_eq!(parts.len(), 3);
        assert_eq!(B64.decode(parts[0]).unwrap().len(), 12);
        assert_eq!(B64.decode(parts[1]).unwrap().len(), 16);
        assert_eq!(B64.decode(parts[2]).unwrap().len(), 3);
    }

    #[test]
    fn cle() {
        assert_eq!(parse_key(&"00".repeat(32)).unwrap(), vec![0u8; 32]);
        assert_eq!(parse_key(&B64.encode([7u8; 32])).unwrap(), vec![7u8; 32]);
        assert!(parse_key("court").is_err());
    }
}
