//! Fusion par la casse et quasi-doublons.
mod common;

use common::*;
use splat_legacy_import::check::analyze;
use splat_legacy_import::legacy::*;

/// Division 1 = saison 1, division 2 = saison 2.
fn play(s: &mut LegacySnapshot, id: i64, team: i64, opponent: i64, division: i64) {
    let mut g = game(id, team, opponent, Some((4, 0)));
    g.division_id = Some(division);
    s.games.push(g);
}

fn with_teams(teams: &[(i64, &str)]) -> LegacySnapshot {
    let mut s = snap();
    s.teams = teams.iter().map(|(i, n)| team(*i, n)).collect();
    s
}

#[test]
fn deux_variantes_sur_des_saisons_disjointes() {
    let mut s = with_teams(&[(1, "Foo Bar"), (2, "foo bar"), (3, "Rival")]);
    play(&mut s, 1, 1, 3, 1);
    play(&mut s, 2, 3, 2, 2);
    s.registrations = vec![Registration { season_id: 2, team_id: 2, created_at: None }];
    s.users = vec![user(10, true), user(11, true), user(12, false)];
    s.members = vec![
        member(1, 10, "captain", "2024-05-01"),
        member(2, 10, "member", "2024-03-01"),
        member(2, 11, "member", "2024-04-01"),
        member(1, 12, "member", "2024-01-01"), // sans discord_id : écarté
    ];
    let a = analyze(&s, None);
    assert_eq!((a.merged_groups, a.absorbed_teams), (1, 1));
    assert!(a.findings.iter().all(|f| f.key != "team-case:1" && !f.key.starts_with("team:")));
    let n = &a.normalized;
    assert_eq!(n.team_of[&2], 1);
    assert_eq!(n.team_names[&1], "foo bar"); // variante de la saison la plus récente
    assert!(!n.team_names.contains_key(&2));
    assert_eq!(n.games.iter().map(|g| (g.team1, g.team2)).collect::<Vec<_>>(), [(1, 3), (3, 1)]);
    assert!(n.registrations.contains(&(2, 1)));
    assert_eq!(n.members.len(), 2);
    assert!(n.members[&(1, 10)].captain);
    assert_eq!(n.members[&(1, 10)].joined_at.as_deref(), Some("2024-03-01"));
    assert!(!n.members[&(1, 11)].captain);
}

#[test]
fn trois_variantes() {
    let mut s = with_teams(&[(1, "Abc"), (2, "ABC"), (3, "abc"), (4, "Rival")]);
    play(&mut s, 1, 1, 4, 1);
    play(&mut s, 2, 4, 2, 2);
    let a = analyze(&s, None);
    assert_eq!((a.merged_groups, a.absorbed_teams), (1, 2));
    assert_eq!(a.normalized.team_names[&1], "ABC");
    assert!(a.normalized.team_of.values().filter(|v| **v == 1).count() == 3);
}

#[test]
fn deux_variantes_la_meme_saison() {
    let mut s = with_teams(&[(1, "Foo"), (2, "FOO"), (3, "Rival")]);
    play(&mut s, 1, 1, 3, 1);
    play(&mut s, 2, 2, 3, 1);
    let a = analyze(&s, None);
    assert_eq!(a.merged_groups, 0);
    let f = a.findings.iter().find(|f| f.key == "team-case:1").expect("constat");
    assert_eq!(f.reasons, ["case_duplicate_same_season"]);
    assert_eq!((a.normalized.team_of[&1], a.normalized.team_of[&2]), (1, 2));
    // Le couple de variantes séparées n'apparaît pas en plus comme quasi-doublon.
    assert!(a.findings.iter().all(|f| !f.key.starts_with("team-near:1-2")));
}

#[test]
fn variantes_sans_saison_plus_petit_id() {
    let s = with_teams(&[(5, "zed"), (2, "Zed")]);
    let a = analyze(&s, None);
    assert_eq!(a.normalized.team_of[&5], 2);
    assert_eq!(a.normalized.team_names[&2], "Zed");
}

fn near_keys(names: &[&str], same_season: bool) -> Vec<(String, bool)> {
    let mut s = with_teams(&[(1, names[0]), (2, names[1])]);
    play(&mut s, 1, 1, 2, 1);
    if !same_season {
        s.games.clear(); // saisons distinctes : 1 en saison 1, 2 en saison 2
        s.registrations = vec![
            Registration { season_id: 1, team_id: 1, created_at: None },
            Registration { season_id: 2, team_id: 2, created_at: None },
        ];
    }
    analyze(&s, None)
        .findings
        .into_iter()
        .filter(|f| f.key.starts_with("team-near:"))
        .map(|f| (f.key.clone(), f.expected["same_season"].as_bool().unwrap()))
        .collect()
}

#[test]
fn quasi_doublons_detectes() {
    for pair in [
        ["Ink Soul : Maria", "Ink Souls Maria"], // ponctuation
        ["Abc Def", "Abcs Def"],                 // pluriel
        ["Abcd Squids", "Abcd"],                 // suffixe
        ["Nozomi Team", "Nozomi"],               // « Team » final
        ["X : Y", "X Y"],
        ["Éclair Ünique", "Eclair Unique"], // diacritiques
    ] {
        assert_eq!(near_keys(&pair, false), [("team-near:1-2".to_string(), false)], "{pair:?}");
    }
}

#[test]
fn quasi_doublons_non_detectes_et_meme_saison() {
    assert!(near_keys(&["Foo Bar", "Quux Zedder"], true).is_empty());
    assert_eq!(near_keys(&["Nozomi Team", "Nozomi"], true), [("team-near:1-2".to_string(), true)]);
}
