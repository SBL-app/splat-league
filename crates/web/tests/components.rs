//! Rendu des composants de mise en page, via de petits gabarits de test.

use askama::Template;
use splat_web::ui::{BreadcrumbItem, NO_CRUMBS};

macro_rules! tpl {
    ($name:ident { $($f:ident : $t:ty),* }, $src:literal) => {
        #[derive(Template)]
        #[template(source = $src, ext = "html")]
        #[allow(dead_code)]
        struct $name<'a> {
            $($f: $t),*
        }
    };
}

fn crumbs() -> Vec<BreadcrumbItem> {
    vec![BreadcrumbItem::link("Accueil", "/"), BreadcrumbItem::link("Saisons", "/saisons"), BreadcrumbItem::current("Saison 1")]
}

tpl!(Crumbs { items: &'a [BreadcrumbItem] }, "{% import \"components/layout.html\" as ui %}{% call ui::breadcrumbs(items) %}{% endcall %}");

#[test]
fn breadcrumbs_dernier_element_courant_sans_lien() {
    let items = crumbs();
    let html = Crumbs { items: &items }.render().unwrap();
    assert!(html.contains(r#"<nav class="breadcrumbs" aria-label="Fil d'Ariane">"#) && html.contains("<ol>"));
    assert!(html.contains(r#"<a href="/">Accueil</a>"#) && html.contains(r#"<a href="/saisons">Saisons</a>"#));
    assert!(html.contains(r#"<span aria-current="page">Saison 1</span>"#));
    assert_eq!(html.matches("<a ").count(), 2);
    assert_eq!(html.matches(r#"aria-current="page""#).count(), 1);
    assert_eq!(html.matches(r#"aria-hidden="true">/"#).count(), 2);
}

tpl!(Header { crumbs: &'a [BreadcrumbItem], with_actions: bool }, r#"{% import "components/layout.html" as ui %}{% call ui::page_header(title="Saisons", subtitle="Toutes les saisons", crumbs=crumbs, with_actions=with_actions) %}<a class="btn" href="/x">Créer</a>{% endcall %}"#);

#[test]
fn page_header_un_h1_et_fil_seulement_si_fourni() {
    let items = crumbs();
    let html = Header { crumbs: &items, with_actions: true }.render().unwrap();
    assert_eq!(html.matches("<h1").count(), 1);
    assert!(html.contains("Saisons</h1>") && html.contains("Toutes les saisons") && html.contains(r#"class="breadcrumbs""#));
    assert!(html.contains(r#"<div class="page-header-actions">"#) && html.contains("Créer"));
    let html = Header { crumbs: NO_CRUMBS, with_actions: false }.render().unwrap();
    assert_eq!(html.matches("<h1").count(), 1);
    assert!(!html.contains("breadcrumbs") && !html.contains("page-header-actions") && !html.contains("Créer"));
}

tpl!(Err { message: &'a str }, "{% import \"components/layout.html\" as ui %}{% call ui::form_error(message=message) %}{% endcall %}");

#[test]
fn form_error_rien_si_vide() {
    assert!(Err { message: "" }.render().unwrap().trim().is_empty());
    let html = Err { message: "Nom déjà pris" }.render().unwrap();
    assert!(html.contains(r#"role="alert""#) && html.contains("Nom déjà pris"));
}

tpl!(Fld { error: &'a str, hint: &'a str }, r#"{% import "components/layout.html" as ui %}{% call ui::field(label="Nom", for_id="nom", hint=hint, error=error) %}<input id="nom" name="nom">{% endcall %}"#);

#[test]
fn field_erreur_reliee_par_id() {
    let html = Fld { error: "Obligatoire", hint: "Aide" }.render().unwrap();
    assert!(
        html.contains(r#"<label class="field-label" for="nom">Nom</label>"#) && html.contains(r#"<input id="nom" name="nom">"#)
    );
    assert!(html.contains(r#"<p class="field-error" id="nom-error">Obligatoire</p>"#));
    assert!(html.contains(r#"id="nom-hint">Aide"#));
    let html = Fld { error: "", hint: "" }.render().unwrap();
    assert!(!html.contains("nom-error") && !html.contains("nom-hint") && !html.contains("field-invalid"));
}

tpl!(Btn { variant: &'a str }, r#"{% import "components/layout.html" as ui %}{% call ui::button() %}Défaut{% endcall %}|{% call ui::button(variant=variant, type="button", disabled=true, name="action", value="x") %}Autre{% endcall %}"#);

#[test]
fn button_variante_par_defaut_et_attributs() {
    let html = Btn { variant: "danger" }.render().unwrap();
    let (a, b) = html.split_once('|').unwrap();
    assert!(a.contains(r#"class="btn btn-primary" type="submit""#) && !a.contains("disabled"));
    assert!(b.contains(r#"class="btn btn-danger" type="button" disabled name="action" value="x""#));
}

tpl!(Crd { tag: &'a str }, r#"{% import "components/layout.html" as ui %}{% call ui::card(tag=tag, accent=true, class="extra") %}Contenu{% endcall %}|{% call ui::card() %}x{% endcall %}"#);

#[test]
fn card_balise_et_accent() {
    let html = Crd { tag: "article" }.render().unwrap();
    assert!(html.contains(r#"<article class="card card-accent extra">Contenu</article>"#));
    assert!(html.contains(r#"<section class="card">x</section>"#));
}

tpl!(Empty { x: &'a str }, "{% import \"components/layout.html\" as ui %}{% call ui::empty_state() %}Aucune saison pour le moment.{% endcall %}");

#[test]
fn empty_state_contenu() {
    assert!(Empty { x: "" }.render().unwrap().contains(r#"<div class="empty-state">Aucune saison pour le moment.</div>"#));
}

#[test]
fn pas_de_couleur_en_dur_hors_jetons() {
    let css = include_str!("../assets/app.css");
    let re_hex = |l: &str| l.bytes().zip(l.bytes().skip(1)).any(|(a, b)| a == b'#' && b.is_ascii_hexdigit());
    // Après les jetons (jusqu'à la police), aucune couleur littérale.
    let after = css.split("/* ==== Base ==== */").nth(1).unwrap();
    for l in after.lines() {
        assert!(!re_hex(l) && !l.contains("rgb(") && !l.contains("rgba("), "{l}");
    }
}

tpl!(Bare { x: &'a str }, r#"{% import "components/layout.html" as ui %}{% call ui::page_header(title="Titre") %}{% endcall %}"#);

#[test]
fn page_header_valeurs_par_defaut() {
    let html = Bare { x: "" }.render().unwrap();
    assert!(html.contains("Titre</h1>") && !html.contains("breadcrumbs") && !html.contains("page-header-subtitle"));
}
