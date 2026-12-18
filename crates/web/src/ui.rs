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

/// Valeur de `ProgressBar` bornée entre 0 et `max` (`max <= 0` → 0).
pub fn clamped(value: i64, max: i64) -> i64 {
    if max <= 0 { 0 } else { value.clamp(0, max) }
}

/// Pourcentage arrondi (0 à 100) de `ProgressBar`.
pub fn percent(value: i64, max: i64) -> u8 {
    if max <= 0 {
        return 0;
    }
    // i128 : pas de dépassement pour de très grandes valeurs.
    (i128::from(clamped(value, max)) * 100 + i128::from(max) / 2).div_euclid(i128::from(max)) as u8
}

/// Libellé accessible d'un rang : « 1er », « 2e »…
pub fn rank_label(rank: i32) -> String {
    if rank == 1 { "1er".into() } else { format!("{rank}e") }
}

/// Classe de ligne de `Table` pour les trois premiers (`podium-row-<rang>`), vide sinon.
pub fn podium_row_class(rank: i32) -> &'static str {
    match rank {
        1 => "podium-row-1",
        2 => "podium-row-2",
        3 => "podium-row-3",
        _ => "",
    }
}

/// Initiales d'une équipe : première lettre des deux premiers mots, sinon les deux premières lettres ; majuscules.
pub fn initials(name: &str) -> String {
    let mut words = name.split_whitespace();
    let (first, second) = (words.next(), words.next());
    let letters: String = match (first, second) {
        (Some(a), Some(b)) => a.chars().take(1).chain(b.chars().take(1)).collect(),
        (Some(a), None) => a.chars().take(2).collect(),
        _ => return "?".into(),
    };
    letters.to_uppercase()
}

/// Adresse de l'image d'une carte (servie par `/img/stages/{id}.png`).
pub fn stage_image_url(id: &str) -> String {
    format!("/img/stages/{id}.png")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progression_bornee() {
        assert_eq!(percent(-5, 10), 0);
        assert_eq!(percent(15, 10), 100);
        assert_eq!(percent(5, 0), 0);
        assert_eq!(percent(5, -3), 0);
        assert_eq!(percent(1, 3), 33);
        assert_eq!(percent(2, 3), 67);
        assert_eq!((clamped(-5, 10), clamped(15, 10), clamped(5, 0)), (0, 10, 0));
    }

    #[test]
    fn rangs_et_initiales() {
        assert_eq!((rank_label(1).as_str(), rank_label(2).as_str(), rank_label(3).as_str()), ("1er", "2e", "3e"));
        assert_eq!((podium_row_class(1), podium_row_class(3), podium_row_class(4)), ("podium-row-1", "podium-row-3", ""));
        assert_eq!(initials("Les Calmars Fous"), "LC");
        assert_eq!(initials("Inkz"), "IN");
        assert_eq!(initials("  éclair   noir "), "ÉN");
        assert_eq!(initials(""), "?");
    }
}
