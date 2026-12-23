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

/// Fil d'Ariane d'une page du back-office.
pub fn admin_crumbs(current: &str) -> Vec<BreadcrumbItem> {
    vec![BreadcrumbItem::link("Admin", "/admin"), BreadcrumbItem::current(current)]
}

/// Fil d'Ariane d'une page de saison du back-office ; `season_name` vide : la page courante est la saison elle-même.
pub fn season_crumbs(season_id: &uuid::Uuid, season_name: &str, current: &str) -> Vec<BreadcrumbItem> {
    let mut items = vec![BreadcrumbItem::link("Admin", "/admin"), BreadcrumbItem::link("Saisons", "/admin/saisons")];
    if !season_name.is_empty() {
        items.push(BreadcrumbItem::link(season_name, format!("/admin/saisons/{season_id}")));
    }
    items.push(BreadcrumbItem::current(current));
    items
}

/// Pourcentage arrondi de `part` sur `total` (0 si `total` est nul).
pub fn percent(part: usize, total: usize) -> usize {
    (part * 100 + total / 2).checked_div(total).unwrap_or(0)
}

/// Libellé accessible d'un rang : « 1er », « 2e »…
pub fn rank_label(rank: i32) -> String {
    if rank == 1 { "1er".into() } else { format!("{rank}e") }
}

/// Adresse de l'image d'une carte (servie par `/img/stages/{id}.png`).
pub fn stage_image_url(id: &str) -> String {
    format!("/img/stages/{id}.png")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pourcentage_arrondi() {
        assert_eq!((percent(0, 3), percent(1, 3), percent(2, 3), percent(3, 3), percent(0, 0)), (0, 33, 67, 100, 0));
    }

    #[test]
    fn rangs() {
        assert_eq!((rank_label(1).as_str(), rank_label(2).as_str(), rank_label(3).as_str()), ("1er", "2e", "3e"));
    }
}
