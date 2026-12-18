//! Rosters copiés par saison, et interaction avec les décisions.
mod common;

use common::*;
use serde_json::{Value, json};
use splat_legacy_import::check::analyze;
use splat_legacy_import::decisions::{Decisions, parse, validate};
use splat_legacy_import::legacy::*;

fn base() -> LegacySnapshot {
    let mut s = snap();
    s.teams = vec![team(1, "Alpha"), team(2, "Bravo"), team(3, "Charlie")];
    s.games = vec![game(1, 1, 3, Some((4, 0))), game(2, 2, 3, Some((4, 1)))]; // saison 1 : 1 et 2 jouent
    s.users = vec![user(10, true), user(11, true), user(12, false)];
    s
}

#[test]
fn joueur_dans_deux_equipes_la_meme_saison() {
    let mut s = base();
    s.members = vec![member(1, 10, "member", "2024-01-01"), member(2, 10, "member", "2024-01-01")];
    let f = analyze(&s, None).findings;
    let x = f.iter().find(|f| f.key == "roster:10:1").expect("constat");
    assert_eq!(x.reasons, ["roster_conflict"]);
    assert_eq!(x.expected, json!({ "teams": [1, 2] }));
    assert!(x.needs_decision());
}

#[test]
fn roster_de_plus_de_8_informatif() {
    let mut s = base();
    s.users = (10..19).map(|i| user(i, true)).collect();
    s.members = (10..19).map(|i| member(1, i, "member", "2024-01-01")).collect();
    let f = analyze(&s, None).findings;
    let x = f.iter().find(|f| f.key == "roster-size:1:1").expect("constat");
    assert!(!x.needs_decision());
    s.members.pop(); // 8 joueurs : pas de constat
    assert!(analyze(&s, None).findings.iter().all(|f| !f.has("roster_over_8")));
}

#[test]
fn membre_sans_discord_id_absent_du_constat() {
    let mut s = base();
    s.members = vec![member(1, 12, "member", "2024-01-01"), member(2, 12, "member", "2024-01-01")];
    let a = analyze(&s, None);
    assert!(a.findings.iter().all(|f| !f.has("roster_conflict")));
    assert!(a.normalized.members.is_empty());
}

fn doc(findings: &[splat_legacy_import::check::Finding], actions: &[(&str, Value)]) -> Decisions {
    let mut map = serde_json::Map::new();
    for (key, v) in actions {
        let mut v = v.clone();
        if let Some(f) = findings.iter().find(|f| f.key == *key) {
            v["expected"] = f.expected.clone();
        }
        map.insert(key.to_string(), v);
    }
    parse(json!({ "version": 1, "decisions": map }).to_string().as_bytes()).unwrap()
}

fn codes(findings: &[splat_legacy_import::check::Finding], s: &LegacySnapshot, d: &Decisions) -> Vec<(String, &'static str)> {
    validate(findings, s, d).into_iter().map(|p| (p.key, p.code)).collect()
}

#[test]
fn fusion_decidee_qui_cree_un_conflit_de_roster() {
    // 1 « Alpha » (saison 1) et 2 « Alpha Two » (saison 2) sont des quasi-doublons ; 3 joue la saison 2.
    let mut s = snap();
    s.teams = vec![team(1, "Alpha"), team(2, "Alpha Two"), team(3, "Zorro"), team(4, "Qwerty")];
    let mut g2 = game(2, 2, 3, Some((4, 0)));
    g2.division_id = Some(2);
    s.games = vec![game(1, 1, 4, Some((4, 0))), g2];
    s.users = vec![user(10, true)];
    s.members = vec![member(1, 10, "member", "2024-01-01"), member(3, 10, "member", "2024-01-01")];
    assert!(analyze(&s, None).findings.iter().all(|f| !f.has("roster_conflict")));

    let before = analyze(&s, None).findings;
    let d = doc(&before, &[("team-near:1-2", json!({ "action": "merge", "keep_name_of": 1 }))]);
    let after = analyze(&s, Some(&d));
    let c = after.findings.iter().find(|f| f.has("roster_conflict")).expect("nouveau conflit");
    assert_eq!(c.key, "roster:10:2");
    // La décision de fusion est valide, mais le nouveau conflit n'a pas de décision.
    let problems = codes(&after.findings, &s, &d);
    assert!(problems.contains(&("roster:10:2".to_string(), "missing")), "{problems:?}");
    assert!(!problems.iter().any(|(k, _)| k == "team-near:1-2"));
}
