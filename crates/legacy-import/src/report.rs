//! Rapport des classements finaux (#53) : ancienne production (P), recalcul de l'ancienne base (R), nouvelle base (N),
//! comparés équipe par équipe ; chaque écart reçoit une cause de la liste fermée, sinon `NON_EXPLIQUE`.
//! Les deux bases sont seulement lues. Le rapport contient des noms : il ne s'écrit que hors dépôt.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use anyhow::{Context, anyhow};
use serde::Serialize;
use serde_json::Value;
use splat_core::standings::{MatchKind, PlayedMatch, StandingRow, UnknownTeam, compute_standings};
use sqlx::PgPool;
use uuid::Uuid;

use crate::check::{analyze, division_name, season_name};
use crate::decisions::Decisions;
use crate::import::Mapping;
use crate::legacy::LegacySnapshot;
use crate::legacy::status::{Category, category};

/// Règle de rang de l'ancienne production, recopiée dans l'en-tête du rapport.
pub const RANK_RULE: &str = "dépôt `api`, branche `main`, `src/Controller/DivisionController.php`, méthodes \
    `getDivisionDetails` et `getTeamsByDivision` (même tri dans `TeamController::formatTeamWithDetails`) : `usort` des \
    lignes `team_stat` de la division par `points` décroissants, rang = position dans la liste, jamais partagé. À points \
    égaux, le tri de PHP 8 est stable et garde l'ordre de `findBy` sans `ORDER BY` : approché ici par le plus petit \
    `team_stat.id`.";

pub const NON_EXPLIQUE: &str = "NON_EXPLIQUE";
const FIELDS: [&str; 7] = ["rang", "joues", "victoires", "defaites", "points", "manches_gagnees", "manches_perdues"];

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Line {
    pub rang: i64,
    pub joues: i64,
    pub victoires: i64,
    pub defaites: i64,
    pub points: i64,
    pub manches_gagnees: i64,
    pub manches_perdues: i64,
}

impl Line {
    fn values(&self) -> [i64; 7] {
        [self.rang, self.joues, self.victoires, self.defaites, self.points, self.manches_gagnees, self.manches_perdues]
    }

    fn of<T>(x: &StandingRow<T>) -> Line {
        Line {
            rang: x.rank as i64,
            joues: x.played.into(),
            victoires: x.wins.into(),
            defaites: x.losses.into(),
            points: x.points.into(),
            manches_gagnees: x.games_won.into(),
            manches_perdues: x.games_lost.into(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Cause {
    pub cause: &'static str,
    /// Clé de décision, clé de constat ou ancien id qui justifie la cause.
    pub element: String,
}

#[derive(Debug, Serialize)]
pub struct Gap {
    pub equipe: String,
    pub ancien_id: i64,
    pub etape: &'static str,
    pub champs: Vec<&'static str>,
    pub causes: Vec<Cause>,
}

#[derive(Debug, Serialize)]
pub struct TeamRow {
    pub equipe: String,
    /// Ancien `team.id` canonique après la seule fusion par la casse ; 0 : équipe de N absente de la correspondance.
    pub ancien_id: i64,
    pub p: Option<Line>,
    pub r: Option<Line>,
    pub n: Option<Line>,
}

#[derive(Debug, Serialize)]
pub struct DivisionReport {
    pub saison: String,
    pub division: String,
    pub ancien_id: i64,
    /// Classement N impossible à calculer (le site échoue de même).
    pub n_erreur: Option<String>,
    pub equipes: Vec<TeamRow>,
    pub ecarts: Vec<Gap>,
}

/// Contenu de `classements.json`.
#[derive(Debug, Serialize)]
pub struct Report {
    pub regle_rang_p: &'static str,
    pub divisions: Vec<DivisionReport>,
}

/// Comptes seuls : c'est tout ce que le binaire écrit sur sa sortie standard.
#[derive(Debug, Serialize)]
pub struct Summary {
    pub divisions: usize,
    pub ecarts: usize,
    pub ecarts_par_cause: BTreeMap<&'static str, usize>,
    pub non_explique: usize,
    /// Divisions dont le classement N échoue : la page du site échouera de même. Bloquant comme `NON_EXPLIQUE`.
    pub divisions_n_impossible: usize,
}

impl Report {
    pub fn summary(&self) -> Summary {
        let gaps: Vec<&Gap> = self.divisions.iter().flat_map(|d| &d.ecarts).collect();
        let mut by_cause = BTreeMap::new();
        for c in gaps.iter().flat_map(|g| &g.causes) {
            *by_cause.entry(c.cause).or_default() += 1;
        }
        let non_explique = by_cause.get(NON_EXPLIQUE).copied().unwrap_or(0);
        Summary {
            divisions: self.divisions.len(),
            ecarts: gaps.len(),
            ecarts_par_cause: by_cause,
            non_explique,
            divisions_n_impossible: self.divisions.iter().filter(|d| d.n_erreur.is_some()).count(),
        }
    }

    /// Code de sortie de `etl report` : 1 si un écart est `NON_EXPLIQUE` ou si un classement N est incalculable.
    pub fn blocking(&self) -> bool {
        let s = self.summary();
        s.non_explique > 0 || s.divisions_n_impossible > 0
    }
}

fn changed(a: Option<Line>, b: Option<Line>) -> Vec<&'static str> {
    match (a, b) {
        (Some(a), Some(b)) => {
            FIELDS.iter().zip(a.values().into_iter().zip(b.values())).filter(|(_, (x, y))| x != y).map(|(f, _)| *f).collect()
        }
        (None, None) => vec![],
        _ => FIELDS.to_vec(),
    }
}

fn cause(cause: &'static str, element: impl Into<String>) -> Cause {
    Cause { cause, element: element.into() }
}

/// `mapping` : contenu de `correspondance.csv` (import #51).
pub async fn report(target: &PgPool, s: &LegacySnapshot, d: &Decisions, mapping: &Mapping) -> anyhow::Result<Report> {
    // P et R : fusion par la casse seule ; N : toutes les fusions et décisions, comme l'import.
    let case = analyze(s, None).normalized;
    let finale = analyze(s, Some(d)).normalized;
    let cc = |id: i64| case.team_of.get(&id).copied().unwrap_or(id);
    let fc = |id: i64| finale.team_of.get(&id).copied().unwrap_or(id);
    let action = |key: &str| d.decisions.get(key).and_then(|x| x.action.as_deref());
    let decided_season_division = |key: &str| d.decisions.get(key).and_then(|x| x.fields.get("division")).and_then(Value::as_i64);
    let decided_division =
        |game: i64| d.decisions.get(&format!("match:{game}")).and_then(|x| x.fields.get("division")).and_then(Value::as_i64);

    let team_uuid: HashMap<i64, Uuid> = mapping.iter().filter(|m| m.0 == "team").map(|m| (m.1, m.2)).collect();
    // Équipe de la nouvelle base -> plus petit ancien id qui y mène.
    let mut uuid_team: HashMap<Uuid, i64> = HashMap::new();
    for (&old, &new) in &team_uuid {
        uuid_team.entry(new).and_modify(|v| *v = (*v).min(old)).or_insert(old);
    }
    let mut divisions: Vec<(i64, i64, Uuid)> = mapping
        .iter()
        .filter(|m| m.0 == "division")
        .map(|m| Ok((s.season_of_division(Some(m.1)).context("division importée sans saison")?, m.1, m.2)))
        .collect::<anyhow::Result<_>>()?;
    divisions.sort();

    let mut out = vec![];
    for (season, div, new_div) in divisions {
        // P : lignes `team_stat` additionnées par équipe canonique, rangées comme l'ancienne API.
        // Valeur : (ligne, ties, ids des lignes `team_stat`, triés).
        let mut p: BTreeMap<i64, (Line, i64, Vec<i64>)> = BTreeMap::new();
        for t in s.team_stats.iter().filter(|t| t.division_id == Some(div)) {
            let Some(team) = t.team_id else { continue };
            let e = p.entry(cc(team)).or_default();
            e.0.joues += t.wins + t.losses + t.ties;
            e.0.victoires += t.wins;
            e.0.defaites += t.losses;
            e.0.points += t.points;
            e.0.manches_gagnees += t.win_rounds;
            e.0.manches_perdues += t.loose_rounds;
            e.1 += t.ties;
            e.2.push(t.id);
        }
        let mut order: Vec<(i64, i64, i64)> = p.iter().map(|(k, v)| (-v.0.points, v.2[0], *k)).collect();
        order.sort();
        for (i, (_, _, k)) in order.iter().enumerate() {
            p.get_mut(k).unwrap().0.rang = i as i64 + 1;
        }

        // R : anciens matchs de la division, conclus ou forfaits, avec deux scores ; scores bruts.
        let games: Vec<_> = s.games.iter().filter(|g| g.division_id == Some(div)).collect();
        let teams: BTreeSet<i64> = games.iter().flat_map(|g| [cc(g.team1_id), cc(g.team2_id)]).collect();
        let played: Vec<PlayedMatch<i64>> = games
            .iter()
            .filter(|g| g.is_forfeit || s.status_label(g).and_then(category) == Some(Category::Concluded))
            .filter_map(|g| {
                Some(PlayedMatch {
                    kind: MatchKind::Regular,
                    team_a: cc(g.team1_id),
                    team_b: cc(g.team2_id),
                    score_a: i32::try_from(g.score1?).ok()?,
                    score_b: i32::try_from(g.score2?).ok()?,
                })
            })
            .collect();
        let r: BTreeMap<i64, Line> = compute_standings(&teams.iter().copied().collect::<Vec<_>>(), &played)
            .map_err(|e| anyhow!("recalcul de l'ancienne base : {e}"))?
            .iter()
            .map(|x| (x.team_id, Line::of(x)))
            .collect();

        // N : exactement le chemin du site.
        let (mut n, mut n_erreur) = (HashMap::new(), None);
        match splat_db::standings::division_standings(target, new_div).await {
            Ok(Some(st)) => n.extend(st.rows.iter().map(|x| (x.team_id, (Line::of(&x.row), x.team_name.clone())))),
            Ok(None) => anyhow::bail!("division importée absente de la nouvelle base"),
            Err(splat_db::Error::Import(e)) => n_erreur = Some(e),
            Err(e) => return Err(e.into()),
        }
        let mut keys: BTreeSet<i64> = p.keys().chain(r.keys()).copied().collect();
        let reached: BTreeSet<Uuid> = keys.iter().filter_map(|k| team_uuid.get(k).copied()).collect();
        let unreached: Vec<&Uuid> = n.keys().filter(|u| !reached.contains(*u)).collect();
        keys.extend(unreached.iter().filter_map(|u| uuid_team.get(*u)).map(|t| cc(*t)));
        // Équipe de N absente de `correspondance.csv` : ligne à part, écart R→N jamais expliqué.
        let mut orphans: Vec<(String, Line)> = unreached
            .iter()
            .filter(|u| !uuid_team.contains_key(**u))
            .map(|u| (format!("{} (hors correspondance)", n[*u].1), n[*u].0))
            .collect();
        orphans.sort_by_key(|o| o.1.rang);

        // Équipes qui jouent ici mais qu'une décision `set_division` rattache ailleurs : `UnknownTeam` côté N.
        // Toute autre erreur de N (score invalide…) reste sans cause.
        let unknown_team = n_erreur.as_deref() == Some(UnknownTeam.to_string().as_str());
        let elsewhere: BTreeSet<String> = finale
            .games
            .iter()
            .filter(|g| g.division_id == Some(div))
            .flat_map(|g| [g.team1, g.team2])
            .map(|t| format!("season-team:{t}:{season}"))
            .filter(|k| unknown_team && action(k) == Some("set_division") && decided_season_division(k) != Some(div))
            .collect();
        // Anciens matchs de la division (d'origine ou décidée) qui touchent l'équipe `k`.
        let touching = |k: i64| {
            s.games.iter().filter(move |g| {
                (g.division_id == Some(div) || decided_division(g.id) == Some(div))
                    && (cc(g.team1_id) == k || cc(g.team2_id) == k)
            })
        };

        let (mut rows, mut gaps) = (vec![], vec![]);
        for k in keys {
            let name = case.team_names.get(&k).cloned().unwrap_or_else(|| "?".into());
            let (pl, rl) = (p.get(&k).map(|x| x.0), r.get(&k).copied());
            let nl = team_uuid.get(&k).and_then(|u| n.get(u)).map(|x| x.0);

            let champs = changed(pl, rl);
            if !champs.is_empty() {
                let mut causes = vec![];
                if champs == ["rang"] {
                    causes.push(cause("tiebreak_order", "rang seul"));
                } else {
                    let (ties, stat_ids) = p.get(&k).map_or((0, vec![]), |x| (x.1, x.2.clone()));
                    if ties > 0 {
                        causes.push(cause("ties", format!("team_stat.ties = {ties}")));
                    }
                    for g in games.iter().filter(|g| g.winner_mismatch() && (cc(g.team1_id) == k || cc(g.team2_id) == k)) {
                        causes.push(cause("winner_column", format!("game:{}", g.id)));
                    }
                    if causes.is_empty() {
                        let element = if stat_ids.is_empty() {
                            "aucune ligne team_stat".to_string()
                        } else {
                            stat_ids.iter().map(|i| format!("team_stat:{i}")).collect::<Vec<_>>().join(", ")
                        };
                        causes.push(cause("team_stat_manual", element));
                    }
                }
                gaps.push(Gap { equipe: name.clone(), ancien_id: k, etape: "P→R", champs, causes });
            }

            let champs = changed(rl, nl);
            if !champs.is_empty() {
                let mut causes = vec![];
                if n_erreur.is_some() {
                    causes.extend(elsewhere.iter().map(|e| cause("set_division", e.clone())));
                } else if champs == ["rang"] {
                    causes.push(cause("tiebreak_order", "rang seul"));
                } else {
                    for g in touching(k) {
                        let key = format!("match:{}", g.id);
                        if matches!(action(&key), Some("historical" | "forfeit" | "unplayed" | "exclude")) {
                            causes.push(cause("owner_decision", key));
                        }
                    }
                    for (key, x) in &d.decisions {
                        let pair = key.strip_prefix("team-near:").and_then(|p| p.split_once('-'));
                        let ids = pair.and_then(|(a, b)| Some((a.parse::<i64>().ok()?, b.parse::<i64>().ok()?)));
                        // Une fusion ne fait qu'ajouter ou retirer l'équipe de la division, jamais changer ses valeurs.
                        let presence = rl.is_none() || nl.is_none();
                        if presence && x.action.as_deref() == Some("merge") && ids.is_some_and(|(a, b)| cc(a) == k || cc(b) == k)
                        {
                            causes.push(cause("near_duplicate_merge", key.clone()));
                        }
                        let excluded = key.strip_prefix("team:").and_then(|t| t.parse::<i64>().ok()).map(cc);
                        if let Some(team) = excluded.filter(|_| x.action.as_deref() == Some("exclude"))
                            && (team == k || touching(k).any(|g| cc(g.team1_id) == team || cc(g.team2_id) == team))
                        {
                            causes.push(cause("excluded_team", key.clone()));
                        }
                    }
                    // Le rattachement décidé ne fait qu'ajouter l'équipe à la division décidée, ou la retirer des autres.
                    let key = format!("season-team:{}:{season}", fc(k));
                    let here = decided_season_division(&key) == Some(div);
                    if action(&key) == Some("set_division") && ((nl.is_none() && !here) || (rl.is_none() && here)) {
                        causes.push(cause("set_division", key));
                    }
                }
                gaps.push(Gap { equipe: name.clone(), ancien_id: k, etape: "R→N", champs, causes });
            }
            rows.push(TeamRow { equipe: name, ancien_id: k, p: pl, r: rl, n: nl });
        }
        for (name, line) in orphans {
            gaps.push(Gap { equipe: name.clone(), ancien_id: 0, etape: "R→N", champs: FIELDS.to_vec(), causes: vec![] });
            rows.push(TeamRow { equipe: name, ancien_id: 0, p: None, r: None, n: Some(line) });
        }
        for g in gaps.iter_mut().filter(|g| g.causes.is_empty()) {
            g.causes.push(cause(NON_EXPLIQUE, ""));
        }
        rows.sort_by_key(|x| (x.r.map_or(i64::MAX, |l| l.rang), x.p.map_or(i64::MAX, |l| l.rang), x.ancien_id));
        out.push(DivisionReport {
            saison: season_name(s, Some(season)),
            division: division_name(s, Some(div)),
            ancien_id: div,
            n_erreur,
            equipes: rows,
            ecarts: gaps,
        });
    }
    Ok(Report { regle_rang_p: RANK_RULE, divisions: out })
}

fn cell(l: Option<Line>) -> String {
    l.map_or("—".into(), |l| l.values().map(|v| v.to_string()).join(" · "))
}

/// Contenu de `classements.md`.
pub fn markdown(r: &Report) -> String {
    let esc = |v: &str| v.replace('|', "\\|");
    let mut md = String::from("# Classements finaux : ancienne production (P), recalcul (R), nouvelle base (N)\n\n");
    md += &format!("Rang P : {}\n\n", r.regle_rang_p);
    md += "R : `compute_standings` sur les anciens matchs de la division (conclus ou forfaits, deux scores), fusion par la \
           casse seule, aucune décision ; un nul compte comme deux défaites. N : `match_scores::scores` puis \
           `compute_standings` sur la base importée, comme le site.\n\n";
    md += "Chaque cellule : rang · joués · victoires · défaites · points · manches gagnées · manches perdues ; « — » : \
           absente.\n";
    let mut season = None;
    for d in &r.divisions {
        if season != Some(&d.saison) {
            md += &format!("\n## {}\n", esc(&d.saison));
            season = Some(&d.saison);
        }
        md += &format!("\n### {} (ancien id {})\n\n", esc(&d.division), d.ancien_id);
        if let Some(e) = &d.n_erreur {
            md += &format!("**Classement N impossible à calculer** : {}\n\n", esc(e));
        }
        md += "| Équipe | ancien id | P | R | N |\n|---|---|---|---|---|\n";
        for t in &d.equipes {
            md += &format!("| {} | {} | {} | {} | {} |\n", esc(&t.equipe), t.ancien_id, cell(t.p), cell(t.r), cell(t.n));
        }
        if d.ecarts.is_empty() {
            md += "\nAucun écart.\n";
            continue;
        }
        md += "\nÉcarts :\n\n";
        for g in &d.ecarts {
            let causes: Vec<String> = g
                .causes
                .iter()
                .map(|c| if c.element.is_empty() { format!("**{}**", c.cause) } else { format!("`{}` ({})", c.cause, c.element) })
                .collect();
            md += &format!(
                "- {} ({}), {} : {} — {}\n",
                esc(&g.equipe),
                g.ancien_id,
                g.etape,
                g.champs.join(", "),
                causes.join(", ")
            );
        }
    }
    md
}
