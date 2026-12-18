//! Règles pures, sans base.
mod common;

use common::*;
use serde_json::json;
use splat_legacy_import::check::{Finding, analyze};
use splat_legacy_import::legacy::status::{Category, category};
use splat_legacy_import::legacy::*;

fn reasons_of(g: Game) -> Vec<String> {
    let mut s = snap();
    s.teams = vec![team(1, "Alpha"), team(2, "Bravo")];
    let key = format!("match:{}", g.id);
    s.games = vec![g];
    analyze(&s, None).findings.into_iter().find(|f| f.key == key).map(|f| f.reasons).unwrap_or_default()
}

fn g(score: Option<(i64, i64)>, f: impl FnOnce(&mut Game)) -> Vec<String> {
    let mut x = game(1, 1, 2, score);
    f(&mut x);
    reasons_of(x)
}

#[test]
fn statuts() {
    assert_eq!(category("  JOUÉ "), Some(Category::Concluded));
    assert_eq!(category("Terminé"), Some(Category::Concluded));
    assert_eq!(category("Reported"), Some(Category::Postponed));
    assert_eq!(category("pending_result"), Some(Category::AwaitingResult));
    assert_eq!(category("autre"), None);
}

#[test]
fn matchs_conformes() {
    for score in [(4, 0), (0, 4), (4, 3), (2, 4)] {
        assert!(g(Some(score), |_| {}).is_empty(), "{score:?}");
    }
    // Forfait conforme : l'équipe forfaitaire perd 4-0, quel que soit le libellé (prioritaire).
    assert!(g(Some((0, 4)), |x| (x.is_forfeit, x.forfeit_team) = (true, Some(1))).is_empty());
    assert!(g(Some((4, 0)), |x| (x.is_forfeit, x.forfeit_team, x.status_id) = (true, Some(2), Some(2))).is_empty());
    assert!(g(Some((4, 0)), |x| (x.is_forfeit, x.forfeit_team, x.status_id) = (true, Some(2), None)).is_empty());
}

#[test]
fn chaque_raison_de_match() {
    assert_eq!(g(Some((4, 1)), |x| x.status_id = None), ["unknown_status"]);
    assert_eq!(g(Some((4, 1)), |x| x.status_id = Some(99)), ["unknown_status"]);
    assert_eq!(g(Some((4, 1)), |x| x.status_id = Some(2)), ["not_concluded"]);
    assert_eq!(g(None, |_| {}), ["score_missing"]);
    assert_eq!(g(Some((4, 1)), |x| x.score2 = None), ["score_missing"]);
    assert_eq!(g(Some((3, 3)), |_| {}), ["draw"]);
    assert_eq!(g(Some((0, 0)), |_| {}), ["draw"]);
    assert_eq!(g(Some((3, 2)), |_| {}), ["not_bo7"]);
    assert_eq!(g(Some((5, 1)), |_| {}), ["not_bo7"]);
    // Forfait : mauvais score ou mauvais camp.
    assert_eq!(g(Some((4, 0)), |x| (x.is_forfeit, x.forfeit_team) = (true, Some(1))), ["forfeit_not_4_0"]);
    assert_eq!(g(Some((0, 4)), |x| (x.is_forfeit, x.forfeit_team) = (true, Some(2))), ["forfeit_not_4_0"]);
    assert_eq!(g(Some((4, 2)), |x| (x.is_forfeit, x.forfeit_team) = (true, Some(2))), ["forfeit_not_4_0"]);
    assert_eq!(g(Some((4, 0)), |x| (x.is_forfeit, x.forfeit_team) = (true, None)), ["forfeit_side_unknown"]);
    assert_eq!(g(Some((4, 0)), |x| (x.is_forfeit, x.forfeit_team) = (true, Some(3))), ["forfeit_side_unknown"]);
    assert_eq!(g(Some((4, 1)), |x| x.week = None), ["week_missing"]);
    assert_eq!(g(Some((4, 1)), |x| x.week = Some(0)), ["week_missing"]);
    assert_eq!(g(Some((4, 1)), |x| x.division_id = None), ["division_missing"]);
    assert_eq!(g(Some((4, 1)), |x| x.division_id = Some(9)), ["division_missing"]); // division sans saison
    assert_eq!(g(Some((4, 1)), |x| x.team2_id = 1), ["same_team"]);
}

#[test]
fn plusieurs_raisons_dans_un_seul_constat() {
    assert_eq!(g(Some((3, 2)), |x| x.week = None), ["not_bo7", "week_missing"]);
}

fn find<'a>(findings: &'a [Finding], key: &str) -> Option<&'a Finding> {
    findings.iter().find(|f| f.key == key)
}

#[test]
fn division_et_saison() {
    let mut s = snap();
    s.divisions.push(Division { id: 4, name: "Elite".into(), season_id: Some(1) });
    s.divisions.push(Division { id: 5, name: "Division 2 bis".into(), season_id: Some(1) }); // rang 2 en double avec la division 3
    s.seasons.push(Season { id: 3, name: "S3".into(), start_date: None });
    let f = analyze(&s, None).findings;
    assert!(find(&f, "division:4").is_some_and(|x| x.has("division_rank")));
    assert!(find(&f, "division:3").is_some() && find(&f, "division:5").is_some());
    assert!(find(&f, "division:1").is_none() && find(&f, "division:2").is_none()); // même rang, saisons différentes
    assert!(find(&f, "season:3").is_some_and(|x| x.has("season_start_missing")));
    assert!(find(&f, "season:1").is_none());
}

#[test]
fn equipe_sans_match() {
    let mut s = snap();
    s.teams = vec![team(1, "Alpha"), team(2, "Bravo"), team(3, "Charlie")];
    s.games = vec![game(1, 1, 2, Some((4, 0)))];
    let f = analyze(&s, None).findings;
    assert_eq!(f.iter().map(|x| x.key.as_str()).collect::<Vec<_>>(), ["team:3"]);
    assert_eq!(f[0].reasons, ["team_without_match"]);
}

#[test]
fn deux_divisions_dans_la_meme_saison() {
    let mut s = snap();
    s.teams = vec![team(1, "Alpha"), team(2, "Bravo")];
    let mut g2 = game(2, 1, 2, Some((4, 0)));
    g2.division_id = Some(3);
    s.games = vec![game(1, 1, 2, Some((4, 0))), g2];
    let f = analyze(&s, None).findings;
    let x = find(&f, "season-team:1:1").expect("constat");
    assert_eq!(x.reasons, ["team_two_divisions"]);
    assert_eq!(x.expected, json!({ "divisions": [1, 3] }));
    assert!(find(&f, "season-team:2:1").is_some());
}
