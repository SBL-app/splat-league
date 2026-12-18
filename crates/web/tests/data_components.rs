//! Rendu des composants de données, via de petits gabarits de test.

use askama::Template;
use splat_db::models::{MatchStatus, SeasonStatus};

macro_rules! tpl {
    ($name:ident { $($f:ident : $t:ty),* }, $src:literal) => {
        #[derive(Template)]
        #[template(source = $src, ext = "html")]
        #[allow(dead_code)]
        struct $name {
            $($f: $t),*
        }
    };
}

tpl!(Match { s: MatchStatus }, "{% import \"components/data.html\" as ui %}{% call ui::match_status_badge(s) %}{% endcall %}");
tpl!(Season { s: SeasonStatus }, "{% import \"components/data.html\" as ui %}{% call ui::season_status_badge(s) %}{% endcall %}");

#[test]
fn badges_de_statut_pour_toutes_les_valeurs() {
    use MatchStatus::*;
    for (s, label, tone) in [
        (Unscheduled, "à planifier", "neutral"),
        (Scheduled, "planifié", "info"),
        (InProgress, "en cours", "success"),
        (AwaitingValidation, "en attente de validation", "warning"),
        (Validated, "validé", "success"),
        (Disputed, "contesté", "danger"),
        (StaffDecision, "décision du staff", "warning"),
        (Forfeit, "forfait", "danger"),
    ] {
        let html = Match { s }.render().unwrap();
        assert!(html.contains(&format!("badge badge-{tone}")) && html.contains(label), "{label}");
        assert_eq!(html.contains("badge-dot"), s == InProgress, "{label}");
    }
    use SeasonStatus::*;
    for (s, label, tone) in [
        (Draft, "en préparation", "neutral"),
        (Registration, "inscriptions ouvertes", "info"),
        (Running, "en cours", "success"),
        (Finished, "terminée", "neutral"),
    ] {
        let html = Season { s }.render().unwrap();
        assert!(html.contains(&format!("badge badge-{tone}")) && html.contains(label), "{label}");
        assert_eq!(html.contains("badge-dot"), s == Running, "{label}");
    }
}

tpl!(
    Bar { v: i64, m: i64 },
    "{% import \"components/data.html\" as ui %}{% call ui::progress_bar(v, m, \"Avancement de la saison\") %}{% endcall %}"
);

#[test]
fn progress_bar_bornee_et_aria() {
    for (v, m, now, pct) in [(-5, 10, 0, 0), (15, 10, 10, 100), (5, 0, 0, 0), (3, 10, 3, 30)] {
        let html = Bar { v, m }.render().unwrap();
        assert!(
            html.contains(r#"role="progressbar""#)
                && html.contains(r#"aria-label="Avancement de la saison""#)
                && html.contains(r#"aria-valuemin="0""#)
        );
        assert!(html.contains(&format!(r#"aria-valuemax="{m}" aria-valuenow="{now}""#)), "{v}/{m}");
        assert!(html.contains(&format!("--progress: {pct}%")) && html.contains(&format!("{pct} %")), "{v}/{m}");
    }
}

tpl!(Rank { r: i32 }, "{% import \"components/data.html\" as ui %}{% call ui::rank_badge(r) %}{% endcall %}");

#[test]
fn rank_badge_medailles_et_chiffre_seul() {
    for (r, label) in [(1, "1er"), (2, "2e"), (3, "3e")] {
        let html = Rank { r }.render().unwrap();
        assert!(html.contains(&format!(r#"rank-badge-{r}" aria-label="{label}""#)), "{r}");
    }
    let html = Rank { r: 4 }.render().unwrap();
    assert!(html.contains(r#"<span class="rank-plain">4</span>"#) && !html.contains("rank-badge"));
}

tpl!(Tbl { caption: &'static str }, "{% import \"components/data.html\" as ui %}{% call ui::table(caption=caption) %}<tbody><tr class=\"{{ splat_web::ui::podium_row_class(1) }}\"><td>x</td></tr></tbody>{% endcall %}");

#[test]
fn table_defilement_accessible() {
    let html = Tbl { caption: "Classement" }.render().unwrap();
    assert!(html.contains(r#"tabindex="0" role="region" aria-label="Classement""#) && html.contains("<caption"));
    assert!(html.contains(r#"class="podium-row-1""#) && html.contains("<tbody>"));
    let html = Tbl { caption: "" }.render().unwrap();
    assert!(html.contains(r#"tabindex="0""#) && !html.contains("role=") && !html.contains("<caption"));
}

tpl!(Avatar { name: &'static str }, "{% import \"components/data.html\" as ui %}{% call ui::team_avatar(name) %}{% endcall %}|{% call ui::team_avatar(name, size=64) %}{% endcall %}");

#[test]
fn team_avatar_initiales_et_decoratif() {
    let html = Avatar { name: "Les Calmars Fous" }.render().unwrap();
    let (a, b) = html.split_once('|').unwrap();
    assert!(a.contains(r#"aria-hidden="true""#) && a.contains(">LC<") && a.contains("--avatar-size: 40px"));
    assert!(b.contains("--avatar-size: 64px"));
    assert!(Avatar { name: "Inkz" }.render().unwrap().contains(">IN<"));
}

#[test]
fn pas_de_couleur_en_dur_hors_jetons() {
    let css = include_str!("../assets/app.css");
    let after = css.split("/* ==== Base ==== */").nth(1).unwrap();
    for l in after.lines() {
        let hex = l.bytes().zip(l.bytes().skip(1)).any(|(a, b)| a == b'#' && b.is_ascii_hexdigit());
        assert!(!hex && !l.contains("rgb(") && !l.contains("rgba("), "{l}");
    }
}
