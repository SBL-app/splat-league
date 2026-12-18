//! Validation du fichier de décisions.
mod common;

use common::*;
use serde_json::{Value, json};
use splat_legacy_import::check::{Finding, analyze};
use splat_legacy_import::decisions::{Decisions, parse, validate};
use splat_legacy_import::legacy::*;

/// Constats : `match:1` (nul 3-3, semaine absente), `team:3` (sans match), `season:3` (sans date).
fn base() -> LegacySnapshot {
    let mut s = snap();
    s.teams = vec![team(1, "Alpha"), team(2, "Bravo"), team(3, "Charlie")];
    let mut g = game(1, 1, 2, Some((3, 3)));
    g.week = None;
    s.games = vec![g];
    s.seasons.push(Season { id: 3, name: "S3".into(), start_date: None });
    s
}

fn doc(findings: &[Finding], actions: &[(&str, Value)]) -> Decisions {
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

fn complete() -> Vec<(&'static str, Value)> {
    vec![
        ("match:1", json!({ "action": "historical", "score": [4, 3], "week": 2 })),
        ("team:3", json!({ "action": "exclude" })),
        ("season:3", json!({ "action": "set_first_monday", "first_monday": "2024-09-02" })),
    ]
}

fn problems(s: &LegacySnapshot, actions: &[(&str, Value)]) -> Vec<(String, &'static str)> {
    let f = analyze(s, None).findings;
    validate(&f, s, &doc(&f, actions)).into_iter().map(|p| (p.key, p.code)).collect()
}

#[test]
fn fichier_complet_sans_probleme() {
    assert_eq!(problems(&base(), &complete()), []);
}

#[test]
fn modele_non_rempli_donne_missing_partout() {
    let s = base();
    let f = analyze(&s, None).findings;
    let nulls: Vec<_> = f.iter().map(|x| (x.key.as_str(), json!({ "action": null }))).collect();
    let p = problems(&s, &nulls);
    assert_eq!(p.len(), 3);
    assert!(p.iter().all(|(_, c)| *c == "missing"));
    assert_eq!(problems(&s, &[]).len(), 3); // clé absente : aussi missing
}

#[test]
fn stale_unknown_key_invalid() {
    let s = base();
    let f = analyze(&s, None).findings;
    let mut stale = doc(&f, &complete());
    stale.decisions.get_mut("team:3").unwrap().expected = Some(json!({ "name": "Autre" }));
    assert_eq!(validate(&f, &s, &stale).iter().map(|p| (p.key.as_str(), p.code)).collect::<Vec<_>>(), [("team:3", "stale")]);

    let mut all = complete();
    all.push(("match:99", json!({ "action": "exclude" })));
    assert_eq!(problems(&s, &all), [("match:99".to_string(), "unknown_key")]);

    for bad in [
        json!({ "action": "historical", "score": [3, 3], "week": 2 }), // nul
        json!({ "action": "historical", "score": [4, 3] }),            // semaine obligatoire
        json!({ "action": "historical", "score": [4, 3], "week": 0 }),
        json!({ "action": "forfeit", "loser": "team3", "week": 2 }),
        json!({ "action": "unplayed", "week": 2, "extra": 1 }), // champ inconnu
        json!({ "action": "n_importe_quoi" }),
    ] {
        let mut a = complete();
        a[0] = ("match:1", bad.clone());
        assert_eq!(problems(&s, &a), [("match:1".to_string(), "invalid")], "{bad}");
    }
    for ok in [
        json!({ "action": "forfeit", "loser": "team1", "week": 2 }),
        json!({ "action": "unplayed", "week": 3 }),
        json!({ "action": "exclude" }),
    ] {
        let mut a = complete();
        a[0] = ("match:1", ok.clone());
        assert_eq!(problems(&s, &a), [], "{ok}");
    }
}

#[test]
fn autres_actions_invalides() {
    let s = base();
    for (key, bad) in [
        ("season:3", json!({ "action": "set_first_monday", "first_monday": "2024-09-03" })), // un mardi
        ("season:3", json!({ "action": "set_first_monday", "first_monday": "pas une date" })),
        ("team:3", json!({ "action": "set_rank" })),
    ] {
        let mut a = complete();
        a.retain(|(k, _)| *k != key);
        a.push((key, bad.clone()));
        assert_eq!(problems(&s, &a), [(key.to_string(), "invalid")], "{bad}");
    }
}

#[test]
fn same_team_n_accepte_que_exclude_et_merge_refuse_meme_saison() {
    let mut s = snap();
    s.teams = vec![team(1, "Nozomi Team"), team(2, "Nozomi")];
    s.games = vec![game(1, 1, 1, Some((4, 0))), game(2, 1, 2, Some((4, 0)))]; // 1 : same_team ; 2 : conforme
    let near = |action: Value| problems(&s, &[("match:1", json!({ "action": "exclude" })), ("team-near:1-2", action)]);
    assert_eq!(near(json!({ "action": "keep_separate" })), []);
    // Les deux équipes jouent la même saison : `merge` refusé.
    assert_eq!(near(json!({ "action": "merge", "keep_name_of": 2 })), [("team-near:1-2".to_string(), "invalid")]);
    // `same_team` : exclude seulement.
    let p =
        problems(&s, &[("match:1", json!({ "action": "unplayed" })), ("team-near:1-2", json!({ "action": "keep_separate" }))]);
    assert_eq!(p, [("match:1".to_string(), "invalid")]);
}

#[test]
fn fichier_illisible_sans_valeur_dans_le_message() {
    let e = parse(br#"{"version": 1, "decisions": {"match:1": {"action": 12345}}}"#).unwrap_err().to_string();
    assert!(!e.contains("12345"), "{e}");
    assert!(parse(br#"{"version": 2, "decisions": {}}"#).is_err());
}
