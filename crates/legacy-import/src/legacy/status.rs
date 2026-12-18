//! Correspondance des libellés de `game_status.name` (#50).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    Concluded,
    Todo,
    Scheduled,
    InProgress,
    Postponed,
    AwaitingResult,
    Contested,
}

/// `None` : libellé inconnu.
pub fn category(label: &str) -> Option<Category> {
    use Category::*;
    Some(match label.trim().to_lowercase().as_str() {
        "joué" | "played" | "terminé" => Concluded,
        "à jouer" => Todo,
        "scheduled" => Scheduled,
        "en cours" => InProgress,
        "reporté" | "reported" => Postponed,
        "pending_result" => AwaitingResult,
        "contested" => Contested,
        _ => return None,
    })
}
