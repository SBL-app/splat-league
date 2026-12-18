//! Navigation principale de la barre du haut.

pub struct NavItem {
    pub label: &'static str,
    pub to: &'static str,
    /// Affiché seulement aux membres du staff (affichage : l'accès reste contrôlé par la route).
    pub staff_only: bool,
}

/// Jamais de lien vers une page qui n'existe pas encore.
pub const NAV_ITEMS: &[NavItem] = &[
    NavItem { label: "Accueil", to: "/", staff_only: false },
    NavItem { label: "Saisons", to: "/saisons", staff_only: false },
    NavItem { label: "Équipes", to: "/equipes", staff_only: false },
    NavItem { label: "Admin", to: "/admin", staff_only: true },
];

/// `to` est la page courante : `/` seulement pour l'accueil exact, sinon le chemin ou l'un de ses sous-chemins.
pub fn is_active(to: &str, current: &str) -> bool {
    let path = current.split(['?', '#']).next().unwrap_or("/");
    if to == "/" {
        return path == "/";
    }
    path == to || path.strip_prefix(to).is_some_and(|rest| rest.starts_with('/'))
}

/// L'utilisateur connecté est-il du staff ? (affichage des entrées `staff_only`)
pub fn is_staff(user: &Option<crate::pages::Viewer>) -> bool {
    user.as_ref().is_some_and(|u| u.staff)
}

/// Pour les gabarits : `aria-current` de l'entrée selon la page courante de la requête.
pub fn is_current(to: &str) -> bool {
    is_active(to, &crate::theme::current_path())
}

#[cfg(test)]
mod tests {
    use super::is_active;

    #[test]
    fn page_active() {
        assert!(is_active("/", "/"));
        assert!(is_active("/", "/?x=1"));
        assert!(!is_active("/", "/admin"));
        assert!(is_active("/admin", "/admin"));
        assert!(is_active("/admin", "/admin/equipes?x=1"));
        assert!(!is_active("/admin", "/administration"));
    }
}
