//! Arbre des playoffs d'une division ou d'un tournoi (SPEC §12) : place de chaque match et traits, calculés côté serveur.
//!
//! Une colonne par tour, l'arbre gagnant en haut, celui des perdants en dessous, la finale à droite. Toutes les
//! mesures sont en `rem` : l'arbre suit la taille du texte.

use std::collections::HashMap;

use jiff::tz::TimeZone;
use splat_core::playoffs::{Bracket, Part, PlayoffFormat, PlayoffOutcome, Source};
use splat_db::MatchStatus;
use splat_db::playoffs::BracketState;
use splat_db::public::{ScheduleMatch, ScheduleWeek, TeamRef};
use uuid::Uuid;

use crate::public::{fmt_datetime, match_status_label, week_period};
use crate::ui::rank_label;

const BOX_WIDTH: f32 = 17.0;
const BOX_HEIGHT: f32 = 6.5;
const GAP: f32 = 3.0;
/// Écart vertical entre deux matchs voisins du premier tour.
const PITCH: f32 = 7.5;
/// Titre d'un tableau, puis titre et dates d'un tour.
const PART_TITLE: f32 = 2.75;
const ROUND_TITLE: f32 = 3.5;

pub struct TreeTeam {
    /// `None` : pas encore connue.
    pub team: Option<TeamRef>,
    /// D'où viendra l'équipe.
    pub hint: String,
    pub score: Option<i32>,
    pub winner: bool,
}

pub struct TreeMatch {
    pub number: usize,
    /// `None` : match pas encore créé.
    pub id: Option<Uuid>,
    /// Date, statut ou intitulé.
    pub info: String,
    pub teams: [TreeTeam; 2],
    pub left: f32,
    pub top: f32,
}

pub struct TreeRound {
    pub title: String,
    pub period: String,
    pub left: f32,
    pub top: f32,
    pub matches: Vec<TreeMatch>,
}

pub struct TreePart {
    pub title: &'static str,
    pub top: f32,
    pub rounds: Vec<TreeRound>,
}

pub struct Tree {
    pub tournament: bool,
    pub summary: String,
    pub width: f32,
    pub height: f32,
    pub parts: Vec<TreePart>,
    /// Tracé SVG des traits, dans la même unité que les boîtes.
    pub lines: String,
}

/// « 6 équipes, élimination double. »
fn summary(state: &BracketState) -> String {
    let rule = match state.config.format {
        PlayoffFormat::Single => "élimination simple",
        PlayoffFormat::SingleThirdPlace => "élimination simple, avec match pour la 3e place",
        PlayoffFormat::DoubleLowSeeds if state.config.teams == 6 => {
            "élimination double, la 5e et la 6e commencent dans l'arbre perdant"
        }
        PlayoffFormat::Double | PlayoffFormat::DoubleLowSeeds => "élimination double",
    };
    format!("{} équipes, {rule}.", state.config.teams)
}

/// « Tour 2 en cours (Demi-finales). Matchs joués : 1 sur 2. »
pub fn progress(state: &BracketState) -> Option<String> {
    let (round, done, total) = state.progress()?;
    let title = state.bracket.round_title(round);
    let next = if round < state.bracket.rounds() { " Le tour suivant commence quand tous sont joués." } else { "" };
    Some(format!("Tour {round} en cours ({title}). Matchs joués : {done} sur {total}.{next}"))
}

/// Numéro affiché de chaque case : par tour, puis par position.
fn numbers(b: &Bracket) -> Vec<usize> {
    let rank = |i: usize| (b.slots[i].round, b.slots[i].position);
    (0..b.slots.len()).map(|i| 1 + (0..b.slots.len()).filter(|&j| rank(j) < rank(i)).count()).collect()
}

fn hint(source: Source, numbers: &[usize]) -> String {
    match source {
        Source::Seed(n) => format!("{} au classement", rank_label(n as i32)),
        Source::Winner(s) => format!("Vainqueur match {}", numbers[s]),
        Source::Loser(s) => format!("Perdant match {}", numbers[s]),
        Source::BestLoser(a, b) => format!("1er perdant, matchs {} et {}", numbers[a], numbers[b]),
        Source::WorstLoser(a, b) => format!("2e perdant, matchs {} et {}", numbers[a], numbers[b]),
    }
}

/// Hauteur du centre de chaque case dans son tableau, en nombre d'écarts : au milieu des matchs dont elle reçoit les
/// vainqueurs, sinon à la suite. Chaque tableau se parcourt depuis sa dernière case, donc sans croiser les traits.
fn rows(b: &Bracket) -> Vec<f32> {
    fn place(b: &Bracket, i: usize, next: &mut f32, rows: &mut [f32]) -> f32 {
        let losers = |i: usize| b.slots[i].part == Part::Losers;
        let mut from = vec![];
        for source in [b.slots[i].home, b.slots[i].away] {
            if let Source::Winner(w) = source
                && losers(w) == losers(i)
            {
                from.push(place(b, w, next, rows));
            }
        }
        rows[i] = if from.is_empty() {
            *next += 1.0;
            *next - 0.5
        } else {
            from.iter().sum::<f32>() / from.len() as f32
        };
        rows[i]
    }
    let mut rows = vec![0.0; b.slots.len()];
    for part in [Part::Final, Part::Losers] {
        if let Some(last) = b.slots.iter().rposition(|s| s.part == part) {
            place(b, last, &mut 0.0, &mut rows);
        }
    }
    if let Some(third) = b.slots.iter().position(|s| s.part == Part::ThirdPlace) {
        rows[third] = rows[third - 1] + 1.0;
    }
    rows
}

/// `by_id` : équipes de la division, par inscription (`season_teams.id`) ; `weeks` : semaines de la division, dans l'ordre.
pub fn tree(
    state: &BracketState,
    by_id: &HashMap<Uuid, TeamRef>,
    weeks: &[ScheduleWeek],
    tz: &TimeZone,
    tournament: bool,
) -> Tree {
    let b = &state.bracket;
    let (numbers, rows) = (numbers(b), rows(b));
    let weeks: Vec<&ScheduleWeek> = weeks.iter().filter(|w| w.kind == splat_db::WeekKind::Playoff).collect();
    let matches: HashMap<Uuid, &ScheduleMatch> = weeks.iter().flat_map(|w| &w.matches).map(|m| (m.id, m)).collect();
    let is_losers = |i: usize| b.slots[i].part == Part::Losers;
    let depth = |losers: bool| {
        let rows = (0..b.slots.len()).filter(|&i| is_losers(i) == losers).map(|i| rows[i]);
        (rows.fold(0.0, f32::max) + 0.5) * PITCH
    };
    let part_title = if b.is_double() { PART_TITLE } else { 0.0 };
    let head = part_title + ROUND_TITLE;
    let losers_top = head + depth(false) + 1.0;
    let left = |i: usize| (b.slots[i].round - 1) as f32 * (BOX_WIDTH + GAP);
    let center = |i: usize| if is_losers(i) { losers_top } else { 0.0 } + head + rows[i] * PITCH;

    let mut lines = String::new();
    for (i, s) in b.slots.iter().enumerate() {
        for source in [s.home, s.away] {
            if let Source::Winner(w) = source {
                let x = left(i) - GAP / 2.0;
                lines += &format!("M{} {}H{x}V{}H{}", left(w) + BOX_WIDTH, center(w), center(i), left(i));
            }
        }
    }

    let tree_match = |i: usize| {
        let s = b.slots[i];
        let m = state.match_ids[i].and_then(|id| matches.get(&id).copied());
        let sides = [(s.home, m.map(|m| &m.team_a)), (s.away, m.map(|m| &m.team_b))];
        let score = m.and_then(|m| m.score);
        let teams = [0, 1].map(|n| {
            let (source, actual) = sides[n];
            let known = b.team(source, &state.seeds, &state.played).and_then(|id| by_id.get(&id).cloned());
            TreeTeam {
                team: actual.cloned().or(known),
                hint: hint(source, &numbers),
                score: score.map(|s| if n == 0 { s.a } else { s.b }),
                winner: score.is_some_and(|s| (s.winner == splat_core::Side::A) == (n == 0)),
            }
        });
        let when = match m {
            // Équipes connues : le match attend la fin du tour précédent.
            None if tournament && teams.iter().all(|t| t.team.is_some()) => format!("attend le tour {}", s.round - 1),
            None => "à venir".into(),
            Some(m) if m.status == MatchStatus::Forfeit => match_status_label(m.status).into(),
            Some(m) => m.scheduled_at.map_or_else(|| match_status_label(m.status).into(), |t| fmt_datetime(&t, tz)),
        };
        TreeMatch {
            number: numbers[i],
            id: m.map(|m| m.id),
            info: if s.part == Part::ThirdPlace { format!("3e place, {when}") } else { when },
            teams,
            left: left(i),
            top: center(i) - BOX_HEIGHT / 2.0,
        }
    };
    let part = |title, losers: bool, top: f32| TreePart {
        title,
        top,
        rounds: (1..=b.rounds())
            .filter_map(|round| {
                let slots: Vec<usize> =
                    (0..b.slots.len()).filter(|&i| b.slots[i].round == round && is_losers(i) == losers).collect();
                let first = *slots.first()?;
                Some(TreeRound {
                    title: b.title(first),
                    // Les tours d'un tournoi s'enchaînent : pas de dates par tour.
                    period: if tournament {
                        String::new()
                    } else {
                        weeks.get(round as usize - 1).map_or_else(
                            || format!("semaine {round} des playoffs"),
                            |w| week_period(&w.starts_at, &w.ends_at, tz),
                        )
                    },
                    left: left(first),
                    top: top + part_title,
                    matches: slots.into_iter().map(tree_match).collect(),
                })
            })
            .collect(),
    };
    let mut parts = vec![part(if b.is_double() { "Arbre gagnant" } else { "Arbre" }, false, 0.0)];
    if b.is_double() {
        parts.push(part("Arbre perdant", true, losers_top));
    }
    Tree {
        tournament,
        summary: match weeks.first().filter(|_| tournament) {
            Some(w) => format!("{} Début : {}.", summary(state), fmt_datetime(&w.starts_at, tz)),
            None => summary(state),
        },
        width: b.rounds() as f32 * (BOX_WIDTH + GAP) - GAP,
        height: if b.is_double() { losers_top + head + depth(true) } else { head + depth(false) },
        parts,
        lines,
    }
}

/// Colonne « Parcours » du classement de la division ou du tournoi.
pub fn outcome_label(o: PlayoffOutcome, b: &Bracket, tournament: bool) -> String {
    match o {
        PlayoffOutcome::Champion if tournament => "Vainqueur du tournoi".into(),
        PlayoffOutcome::Champion => "Vainqueur des playoffs".into(),
        PlayoffOutcome::Finalist => "Finaliste".into(),
        PlayoffOutcome::Third => "Vainqueur du match pour la 3e place".into(),
        PlayoffOutcome::Fourth => "Perdant du match pour la 3e place".into(),
        PlayoffOutcome::PlaysThirdPlace => "Joue la 3e place".into(),
        PlayoffOutcome::InRace => "En course".into(),
        PlayoffOutcome::NotQualified => "Non qualifiée".into(),
        // La dernière case des perdants porte déjà leur nom dans son titre.
        PlayoffOutcome::Out(slot) if b.slots[slot].part == Part::Losers && b.title(slot).starts_with("Tour") => {
            format!("Éliminée, arbre perdant : {}", b.title(slot).to_lowercase())
        }
        PlayoffOutcome::Out(slot) => format!("Éliminée : {}", b.title(slot).to_lowercase()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use splat_core::playoffs::{PlayoffConfig, TOURNAMENT_MIN};

    /// Aucune boîte n'en recouvre une autre, dans tous les formats.
    #[test]
    fn matchs_sans_recouvrement() {
        for teams in (TOURNAMENT_MIN..=33).chain([64, 100]) {
            for format in PlayoffFormat::ALL {
                let config = PlayoffConfig { teams, format };
                let bracket = Bracket::new(config).unwrap();
                let n = bracket.slots.len();
                let state = BracketState { config, bracket, seeds: vec![], played: vec![None; n], match_ids: vec![None; n] };
                let t = tree(&state, &HashMap::new(), &[], &TimeZone::UTC, true);
                let boxes: Vec<&TreeMatch> = t.parts.iter().flat_map(|p| &p.rounds).flat_map(|r| &r.matches).collect();
                assert_eq!(boxes.len(), n);
                for (i, a) in boxes.iter().enumerate() {
                    assert!(a.top >= ROUND_TITLE && a.top + BOX_HEIGHT <= t.height && a.left + BOX_WIDTH <= t.width);
                    let hit = |b: &&TreeMatch| a.left == b.left && (a.top - b.top).abs() < BOX_HEIGHT;
                    assert!(!boxes[i + 1..].iter().any(hit), "{teams} {format:?}");
                }
                let mut numbers: Vec<usize> = boxes.iter().map(|b| b.number).collect();
                numbers.sort();
                assert_eq!(numbers, (1..=n).collect::<Vec<_>>());
            }
        }
    }
}
