//! Thème clair/sombre : cookie `theme`, lu par un middleware et exposé aux gabarits.
//!
//! Sans cookie (ou valeur inconnue), aucun `data-theme` n'est posé : la préférence du système décide.

use axum::extract::{Form, Request};
use axum::http::{HeaderValue, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;

use crate::roles::safe_return_to;

pub const THEME_COOKIE: &str = "theme";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Theme {
    Light,
    Dark,
}

impl Theme {
    pub fn as_str(self) -> &'static str {
        match self {
            Theme::Light => "light",
            Theme::Dark => "dark",
        }
    }

    fn parse(s: &str) -> Option<Theme> {
        match s {
            "light" => Some(Theme::Light),
            "dark" => Some(Theme::Dark),
            _ => None,
        }
    }
}

/// Valeur du cookie `theme` dans un en-tête `Cookie` ; toute autre valeur → `None`.
pub fn theme_from_cookie_header(header: Option<&str>) -> Option<Theme> {
    header?.split(';').find_map(|kv| {
        let (k, v) = kv.split_once('=')?;
        (k.trim() == THEME_COOKIE).then(|| Theme::parse(v.trim())).flatten()
    })
}

/// Contexte commun à tous les gabarits (thème et page courante), posé par [`context_layer`].
#[derive(Clone, Default)]
struct Ctx {
    theme: Option<Theme>,
    path: String,
}

tokio::task_local! { static CTX: Ctx; }

pub async fn context_layer(req: Request, next: Next) -> Response {
    let cookie = req.headers().get(header::COOKIE).and_then(|v| v.to_str().ok());
    let ctx =
        Ctx { theme: theme_from_cookie_header(cookie), path: req.uri().path_and_query().map_or("/", |p| p.as_str()).to_string() };
    CTX.scope(ctx, next.run(req)).await
}

/// Thème choisi (`None` : inconnu, hors requête ou page d'erreur sans contexte) pour `data-theme` sur `<html>`.
pub fn current() -> Option<&'static str> {
    CTX.try_with(|c| c.theme.map(Theme::as_str)).ok().flatten()
}

/// Page courante (chemin + requête), à renvoyer à `POST /theme` pour y revenir.
pub fn current_path() -> String {
    CTX.try_with(|c| c.path.clone()).unwrap_or_else(|_| "/".into())
}

#[derive(Deserialize)]
pub struct ThemeForm {
    theme: Option<String>,
    next: Option<String>,
}

/// POST /theme : mémorise le choix dans un cookie lisible par la page (pas d'`HttpOnly` utile) et revient à la page d'origine.
pub async fn set_theme(Form(f): Form<ThemeForm>) -> Response {
    let to = safe_return_to(f.next.as_deref()).unwrap_or("/");
    let mut res = Redirect::to(to).into_response();
    if let Some(t) = f.theme.as_deref().and_then(Theme::parse) {
        let c = format!("{THEME_COOKIE}={}; Path=/; Max-Age=31536000; SameSite=Lax", t.as_str());
        res.headers_mut().append(header::SET_COOKIE, HeaderValue::from_str(&c).expect("ASCII"));
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_theme() {
        assert_eq!(theme_from_cookie_header(Some("theme=dark")), Some(Theme::Dark));
        assert_eq!(theme_from_cookie_header(Some("theme=light")), Some(Theme::Light));
        assert_eq!(theme_from_cookie_header(Some("a=1; theme=light")), Some(Theme::Light));
        assert_eq!(theme_from_cookie_header(Some("theme=light; a=1")), Some(Theme::Light));
        assert_eq!(theme_from_cookie_header(None), None);
        assert_eq!(theme_from_cookie_header(Some("a=1")), None);
        assert_eq!(theme_from_cookie_header(Some("theme=neon")), None);
        assert_eq!(theme_from_cookie_header(Some("xtheme=dark")), None);
    }
}
