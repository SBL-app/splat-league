//! Images du jeu : fichiers des cartes, icônes des modes et vignettes de cartes.

use std::collections::BTreeSet;

use askama::Template;
use splat_core::splatoon::{Mode, STAGES};

#[test]
fn une_image_par_carte_et_rien_de_plus() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/img/stages");
    let found: BTreeSet<String> =
        std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    let mut expected: BTreeSet<String> = STAGES.iter().map(|s| format!("{}.png", s.id)).collect();
    expected.insert("SOURCE.md".into());
    assert_eq!(found, expected);
}

#[derive(Template)]
#[template(
    source = r#"{% import "components/mode_icon.html" as mi %}{% call mi::mode_icon(mode, with_label=with_label) %}{% endcall %}"#,
    ext = "html"
)]
struct Icon {
    mode: Mode,
    with_label: bool,
}

#[test]
fn mode_icon_titre_et_libelle() {
    for mode in Mode::ALL {
        let html = Icon { mode, with_label: false }.render().unwrap();
        assert!(html.contains(&format!("<title>{}</title>", mode.name())), "{html}");
        assert!(html.contains(r#"role="img""#) && html.contains(r#"width="20""#) && !html.contains("aria-hidden"), "{html}");
        let html = Icon { mode, with_label: true }.render().unwrap();
        assert!(html.contains(r#"aria-hidden="true""#), "{html}");
        assert!(html.contains(&format!(r#"<span class="mode-icon-label">{}</span>"#, mode.name())), "{html}");
    }
}

#[derive(Template)]
#[template(
    source = r#"{% import "components/stage_image.html" as si %}{% call si::stage_image(stage) %}{% endcall %}|{% call si::stage_image(stage, variant="banner", decorative=true) %}{% endcall %}"#,
    ext = "html"
)]
struct Stage {
    stage: &'static str,
}

#[test]
fn stage_image_alt_et_adresse() {
    let html = Stage { stage: "urchin-underpass" }.render().unwrap();
    let (thumb, banner) = html.split_once('|').unwrap();
    let src = format!(r#"src="{}""#, splat_web::ui::stage_image_url("urchin-underpass"));
    assert!(thumb.contains(&src) && thumb.contains(r#"alt="Passage Turbot""#), "{thumb}");
    assert!(thumb.contains(r#"width="160" height="90" loading="lazy""#) && thumb.contains("stage-image-thumb"), "{thumb}");
    assert!(banner.contains(&src) && banner.contains(r#"alt="" aria-hidden="true""#), "{banner}");
    assert!(banner.contains("stage-image-banner") && banner.contains(r#"width="320" height="180" loading="lazy""#), "{banner}");
}
