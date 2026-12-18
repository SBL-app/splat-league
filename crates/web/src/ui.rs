//! Types partagés par les composants de gabarit (`templates/components/`).

/// Élément du fil d'Ariane : un lien si `to` est renseigné, sinon du texte (page courante).
#[derive(Debug, Clone)]
pub struct BreadcrumbItem {
    pub label: String,
    pub to: Option<String>,
}

impl BreadcrumbItem {
    pub fn link(label: impl Into<String>, to: impl Into<String>) -> Self {
        BreadcrumbItem { label: label.into(), to: Some(to.into()) }
    }

    pub fn current(label: impl Into<String>) -> Self {
        BreadcrumbItem { label: label.into(), to: None }
    }
}

/// Fil d'Ariane vide (valeur par défaut de `page_header`).
pub const NO_CRUMBS: &[BreadcrumbItem] = &[];
