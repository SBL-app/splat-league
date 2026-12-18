use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Roles {
    pub admin: bool,
    pub staff: bool,
}

/// Instantané de rôles plus ancien que ça : non utilisé pour autoriser une action staff/admin.
pub const ROLES_MAX_AGE_MS: i64 = 12 * 60 * 60 * 1000;

/// Rôles d'un membre du serveur Discord ; `None` = non membre. Rôle non configuré → faux.
pub fn roles_from_member(member_roles: Option<&[String]>, admin_role: Option<&str>, staff_role: Option<&str>) -> Roles {
    let has = |role: Option<&str>| matches!((member_roles, role), (Some(m), Some(r)) if m.iter().any(|x| x == r));
    let admin = has(admin_role);
    Roles { admin, staff: admin || has(staff_role) }
}

pub fn roles_are_fresh(checked_at_ms: i64, now_ms: i64) -> bool {
    now_ms - checked_at_ms <= ROLES_MAX_AGE_MS && checked_at_ms <= now_ms + 60_000
}

/// Chemin relatif sûr (`/…`, pas `//…` ni `/\…`) ou `None` : jamais d'URL absolue ni protocol-relative.
pub fn safe_return_to(raw: Option<&str>) -> Option<&str> {
    let raw = raw?;
    if !raw.starts_with('/') || raw.starts_with("//") || raw.starts_with("/\\") || raw.chars().any(char::is_control) {
        return None;
    }
    Some(raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_depuis_le_membre() {
        let r = |m: Option<&[&str]>| {
            let m: Option<Vec<String>> = m.map(|m| m.iter().map(|s| s.to_string()).collect());
            roles_from_member(m.as_deref(), Some("A"), Some("S"))
        };
        assert_eq!(r(Some(&["A"])), Roles { admin: true, staff: true });
        assert_eq!(r(Some(&["S"])), Roles { admin: false, staff: true });
        assert_eq!(r(Some(&["X"])), Roles::default());
        assert_eq!(r(None), Roles::default());
        assert_eq!(roles_from_member(Some(&["A".into(), "S".into()]), None, None), Roles::default());
    }

    #[test]
    fn return_to() {
        for ok in ["/admin", "/divisions/1?x=2", "/"] {
            assert_eq!(safe_return_to(Some(ok)), Some(ok));
        }
        for bad in [
            None,
            Some(""),
            Some("admin"),
            Some("https://evil.com"),
            Some("//evil.com"),
            Some("/\\evil.com"),
            Some("javascript:alert(1)"),
            Some("/a\nb"),
            Some("/\u{7f}"),
        ] {
            assert_eq!(safe_return_to(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn fraicheur_a_la_limite_de_12h() {
        let now = 1_798_761_600_000;
        assert!(roles_are_fresh(now - ROLES_MAX_AGE_MS, now));
        assert!(!roles_are_fresh(now - ROLES_MAX_AGE_MS - 1, now));
    }
}
