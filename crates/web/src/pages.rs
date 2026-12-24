use askama::Template;
use axum::extract::State;
use axum::response::Html;
use axum_extra::extract::CookieJar;
use splat_db::players::current_in_game_name;

use crate::auth::{User, current_organization, get_user};
use crate::ui::BreadcrumbItem;
use crate::{AppError, AppState, render};

/// Éditeur du site et responsable des données personnelles, affiché sur les pages légales.
pub const EDITOR: &str = "naova";
/// Adresse publique : demandes sur les données, signalements, contact général.
pub const CONTACT: &str = "contact@baguette-league.eu";

#[derive(Template)]
#[template(path = "error.html")]
pub struct ErrorPage {
    pub user: Option<Viewer>,
    pub title: String,
    pub details: String,
}

/// Utilisateur affiché dans l'en-tête ; `needs_name` déclenche le bandeau « Déclare ton pseudo en jeu ».
#[derive(Debug, Clone)]
pub struct Viewer {
    pub id: uuid::Uuid,
    pub name: String,
    pub needs_name: bool,
    /// Affichage seulement (entrée « Admin ») : l'accès reste protégé par `require_role`.
    pub staff: bool,
    /// Affichage seulement (onglets du back-office).
    pub admin: bool,
    /// Éléments de la file « à traiter » (staff seulement) : lien « À traiter (n) » de l'en-tête.
    pub to_process: Option<i64>,
}

pub(crate) async fn viewer_of(state: &AppState, user: User) -> Result<Viewer, AppError> {
    let mut conn = state.db.acquire().await?;
    let current = current_in_game_name(&mut conn, user.id, jiff::Timestamp::now()).await?;
    let staff = user.roles.staff;
    let to_process = match (staff, current_organization(state).await) {
        (true, Ok(org)) => Some(splat_db::staff_queue::queue_count(&state.db, org.id).await?),
        _ => None,
    };
    Ok(Viewer {
        id: user.id,
        name: user.discord_username,
        needs_name: current.is_none(),
        staff,
        admin: user.roles.admin,
        to_process,
    })
}

pub(crate) async fn username(state: &AppState, jar: &CookieJar) -> Result<Option<Viewer>, AppError> {
    match get_user(state, jar).await? {
        Some(u) => Ok(Some(viewer_of(state, u).await?)),
        None => Ok(None),
    }
}

/// Pages légales : texte seul, le gabarit porte tout le contenu.
macro_rules! legal_page {
    ($handler:ident, $page:ident, $path:literal, $title:literal) => {
        #[derive(Template)]
        #[template(path = $path)]
        struct $page {
            user: Option<Viewer>,
            crumbs: Vec<BreadcrumbItem>,
        }

        pub async fn $handler(State(state): State<AppState>, jar: CookieJar) -> Result<Html<String>, AppError> {
            let crumbs = vec![BreadcrumbItem::link("Accueil", "/"), BreadcrumbItem::current($title)];
            Ok(render(&$page { user: username(&state, &jar).await?, crumbs }))
        }
    };
}

legal_page!(legal_notice, LegalNotice, "legal/notice.html", "Mentions légales");
legal_page!(privacy, Privacy, "legal/privacy.html", "Confidentialité");
legal_page!(terms, Terms, "legal/terms.html", "Conditions d'utilisation");
