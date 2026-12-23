//! Écran de seeding `/admin/saisons/{id}/placement` (#224, SPEC §16) : premier seeding, second seeding et, sans
//! pré-saison, placement simple.
//!
//! Le formulaire porte tout l'état de l'écran : un champ `l` par ligne, dans l'ordre affiché (`division` à chaque
//! limite, l'UUID de chaque équipe, `reste` avant les équipes à placer). Chaque bouton renvoie cet état ; le serveur
//! applique l'opération et réaffiche la liste, sans rien écrire avant « Enregistrer » ou la validation. Le script
//! `admin-seeding.js` ne fait que déplacer les lignes sur place.

use std::collections::{HashMap, HashSet};

use askama::Template;
use axum::Form;
use axum::extract::{OriginalUri, Path, Query, State as AxumState};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum_extra::extract::CookieJar;
use serde::Deserialize;
use splat_core::roster::ROSTER_MIN;
use splat_db::admin::SeasonOverview;
use splat_db::placement::{PlacementBoard, placement_board};
use splat_db::preseason::{PreviousPlacement, preseason_config};
use splat_db::preseason_placement::set_preseason_eligibility_override;
use splat_db::preseason_weeks::{PreseasonWeekState, preseason_weeks};
use splat_db::second_seeding::{
    ComparedMatch, ComparedTeam, Distribution, SeedingComparison, distribution, seeding_comparison, validate_second_seeding,
};
use splat_db::seeding::{
    FirstSeeding, SeedingTeam, check_split, first_seeding, insert_late_team, save_first_seeding, seeding_version,
};
use splat_db::{Error, MatchOrigin, SeasonStatus};
use uuid::Uuid;

use crate::admin::{overview, page, svc};
use crate::auth::{Role, require_role};
use crate::pages::{Viewer, viewer_of};
use crate::ui::BreadcrumbItem;
use crate::{AppError, AppState};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Vue {
    /// Premier seeding.
    Avant,
    /// Second seeding.
    Apres,
    /// Saison sans pré-saison : placement seul.
    Simple,
}

impl Vue {
    fn as_str(self) -> &'static str {
        match self {
            Vue::Avant => "avant",
            Vue::Apres => "apres",
            Vue::Simple => "simple",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Base {
    /// Classement Elo.
    Actuel,
    /// Premier seeding.
    Prevu,
    /// Divisions déjà validées.
    Enregistre,
}

/// Contenu de la liste. Il y a toujours au moins une division, vide ou non.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Liste {
    order: Vec<Uuid>,
    sizes: Vec<usize>,
    rest: Vec<Uuid>,
}

impl Liste {
    fn new(groups: Vec<Vec<Uuid>>, all: &[Uuid]) -> Liste {
        let sizes: Vec<usize> = groups.iter().map(Vec::len).collect();
        let order = groups.concat();
        let rest = all.iter().copied().filter(|t| !order.contains(t)).collect();
        Liste { order, sizes: if sizes.is_empty() { vec![0] } else { sizes }, rest }
    }

    /// Lit les champs `l`. `None` : forme invalide, équipe inconnue ou répétée. Une équipe absente (inscrite depuis
    /// l'affichage) rejoint celles à placer.
    /// La deuxième valeur donne ces équipes absentes.
    fn parse(lines: &[String], all: &[Uuid]) -> Option<(Liste, Vec<Uuid>)> {
        let (mut l, mut in_rest, mut seen) = (Liste { order: vec![], sizes: vec![], rest: vec![] }, false, HashSet::new());
        for line in lines {
            match line.as_str() {
                "division" if !in_rest => l.sizes.push(0),
                "reste" if !in_rest => in_rest = true,
                id => {
                    let id: Uuid = id.parse().ok().filter(|id| all.contains(id) && seen.insert(*id))?;
                    if in_rest {
                        l.rest.push(id);
                    } else {
                        *l.sizes.last_mut()? += 1;
                        l.order.push(id);
                    }
                }
            }
        }
        let missing: Vec<Uuid> = all.iter().copied().filter(|t| !seen.contains(t)).collect();
        l.rest.extend(&missing);
        (!l.sizes.is_empty()).then_some((l, missing))
    }

    /// Équipes de la division d'index `k` ; vide si elle n'existe pas.
    fn division(&self, k: usize) -> &[Uuid] {
        let start: usize = self.sizes.iter().take(k).sum();
        &self.order[start..start + self.sizes.get(k).copied().unwrap_or(0)]
    }

    fn division_of(&self, index: usize) -> usize {
        let mut end = 0;
        self.sizes.iter().take_while(|n| (end += **n, end <= index).1).count()
    }

    fn remove(&mut self, team: Uuid) {
        self.rest.retain(|t| *t != team);
        if let Some(i) = self.order.iter().position(|t| *t == team) {
            let d = self.division_of(i);
            self.sizes[d] -= 1;
            self.order.remove(i);
        }
    }

    /// Monte ou descend d'une place. Les limites ne bougent pas : l'équipe voisine change de division.
    /// Une équipe à placer entre à la fin de la dernière division.
    fn step(&mut self, team: Uuid, up: bool) {
        match self.order.iter().position(|t| *t == team) {
            Some(i) if up && i > 0 => self.order.swap(i, i - 1),
            Some(i) if !up && i + 1 < self.order.len() => self.order.swap(i, i + 1),
            None if up => self.place(team, usize::MAX),
            _ => {}
        }
    }

    /// Place (1-based) d'une équipe. Seule une équipe jusque-là à placer agrandit une division, celle où elle arrive.
    fn place(&mut self, team: Uuid, place: usize) {
        if let Some(i) = self.order.iter().position(|t| *t == team) {
            self.order.remove(i);
            let to = place.clamp(1, self.order.len() + 1) - 1;
            self.order.insert(to, team);
        } else {
            let to = place.clamp(1, self.order.len() + 1) - 1;
            let d = self.division_of(to).min(self.sizes.len() - 1);
            self.rest.retain(|t| *t != team);
            self.order.insert(to, team);
            self.sizes[d] += 1;
        }
    }

    /// Déplace d'une place la limite entre les divisions d'index `k - 1` et `k` ; aucune des deux ne se vide.
    fn move_limit(&mut self, k: usize, up: bool) {
        if k == 0 || k >= self.sizes.len() {
            return;
        }
        let (from, to) = if up { (k - 1, k) } else { (k, k - 1) };
        if self.sizes[from] > 1 {
            self.sizes[from] -= 1;
            self.sizes[to] += 1;
        }
    }

    /// Coupe en deux la division la plus grande (la dernière à égalité), ou ajoute une division vide. Les divisions
    /// d'index inférieur à `from` gardent leur rang.
    fn add_division(&mut self, from: usize) {
        match (from..self.sizes.len()).max_by_key(|&d| self.sizes[d]) {
            Some(d) if self.sizes[d] >= 2 => {
                let half = self.sizes[d] / 2;
                self.sizes[d] -= half;
                self.sizes.insert(d + 1, half);
            }
            _ => self.sizes.push(0),
        }
    }

    /// Retire la limite `k` : ses équipes rejoignent la division du dessus.
    fn remove_division(&mut self, k: usize) {
        if k > 0 && k < self.sizes.len() {
            self.sizes[k - 1] += self.sizes.remove(k);
        }
    }
}

/// Tout ce que l'écran lit en base.
struct Data {
    overview: SeasonOverview,
    /// Lue avant le reste : voir [`seeding_version`].
    version: String,
    board: PlacementBoard,
    first: FirstSeeding,
    /// Dès que le premier seeding est enregistré.
    cmp: Option<SeedingComparison>,
    distribution: Distribution,
    preseason: bool,
    teams: HashMap<Uuid, TeamView>,
    /// Par ordre alphabétique.
    all: Vec<Uuid>,
}

#[derive(Clone)]
struct TeamView {
    id: Uuid,
    name: String,
    roster_size: i64,
    previous: Option<PreviousPlacement>,
    /// Dernière saison jouée, quand ce n'est pas la saison précédente.
    older: Option<String>,
    cmp: Option<ComparedTeam>,
    ineligible: Option<String>,
    forced: bool,
}

impl TeamView {
    fn small(&self) -> bool {
        self.roster_size < ROSTER_MIN
    }

    fn history(&self) -> String {
        match (&self.previous, &self.older) {
            (Some(p), _) => format!("Saison précédente : {}, {}", p.division_name, nth(p.rank as usize)),
            (None, Some(o)) => format!("Dernière saison : {o}"),
            _ => "Nouvelle équipe".into(),
        }
    }
}

impl Data {
    async fn load(state: &AppState, season_id: &str) -> Result<Data, AppError> {
        let not_found = |e| AppError::status(StatusCode::NOT_FOUND, e);
        let overview = overview(state, season_id).await?;
        let (db, sid) = (&state.db, overview.season.id);
        let version = seeding_version(db, sid).await?;
        let board = svc(placement_board(db, sid).await)?.map_err(not_found)?;
        let first = svc(first_seeding(db, sid).await)?.map_err(not_found)?;
        let distribution = svc(distribution(db, sid, jiff::Timestamp::now()).await)?.map_err(not_found)?;
        let preseason = preseason_config(db, sid).await?.is_some();
        let cmp = if first.saved { Some(svc(seeding_comparison(db, sid).await)?.map_err(not_found)?) } else { None };
        let older: HashMap<Uuid, String> = (board.divisions.iter().flat_map(|d| &d.teams).chain(&board.unplaced))
            .filter_map(|t| Some((t.season_team_id, t.previous_division.as_ref()?)))
            .map(|(id, p)| (id, format!("{} ({})", p.division_name, p.season_name)))
            .collect();
        let mut teams: HashMap<Uuid, TeamView> = (first.order.iter().chain(&first.to_place).cloned())
            .map(|t| {
                let id = t.season_team_id;
                let older = older.get(&id).cloned();
                let (name, roster_size, previous) = (t.team_name, t.roster_size, t.previous);
                (id, TeamView { id, name, roster_size, previous, older, cmp: None, ineligible: None, forced: false })
            })
            .collect();
        if let Some(c) = &cmp {
            for t in &c.teams {
                if let Some(v) = teams.get_mut(&t.season_team_id) {
                    (v.ineligible, v.forced, v.cmp) = (t.ineligible.clone(), t.forced, Some(t.clone()));
                }
            }
            for t in &c.unranked {
                if let Some(v) = teams.get_mut(&t.season_team_id) {
                    (v.ineligible, v.forced) = (t.ineligible.clone(), t.forced);
                }
            }
        }
        let mut all: Vec<Uuid> = teams.keys().copied().collect();
        all.sort_by_cached_key(|t| (teams[t].name.to_lowercase(), *t));
        Ok(Data { overview, version, board, first, cmp, distribution, preseason, teams, all })
    }

    fn not_started(&self) -> bool {
        matches!(self.overview.season.status, SeasonStatus::Draft | SeasonStatus::Registration)
    }

    /// Vue demandée si elle existe, sinon celle qui correspond à l'avancement.
    fn vue(&self, asked: Option<&str>) -> Vue {
        // Pré-saison configurée mais jamais commencée, saison lancée : il ne reste que le placement.
        if !self.preseason || (!self.first.saved && !self.not_started()) {
            return Vue::Simple;
        }
        match asked {
            Some("avant") => Vue::Avant,
            Some("apres") if self.first.saved => Vue::Apres,
            _ if self.first.saved && (self.distribution.open || !self.not_started()) => Vue::Apres,
            _ => Vue::Avant,
        }
    }

    fn editable(&self, vue: Vue) -> bool {
        match vue {
            Vue::Avant => self.first.frozen_at.is_none() && self.not_started(),
            _ => {
                let d = &self.board.divisions;
                let open = self.distribution.open && self.overview.season.status != SeasonStatus::Finished;
                open && (d.is_empty() || d.iter().any(|d| !d.has_schedule))
            }
        }
    }

    /// Division d'index `k` dont le calendrier est généré : ses équipes ne changent plus.
    fn locked(&self, vue: Vue, k: usize) -> bool {
        vue != Vue::Avant && self.board.divisions.iter().any(|d| d.rank as usize == k + 1 && d.has_schedule)
    }

    /// Équipe d'une division au calendrier généré : elle n'en bouge plus, même sous le roster minimum.
    fn in_locked_division(&self, vue: Vue, t: &Uuid) -> bool {
        vue != Vue::Avant && self.board.divisions.iter().any(|d| d.has_schedule && d.teams.iter().any(|x| x.season_team_id == *t))
    }

    fn any_locked(&self, vue: Vue) -> bool {
        vue != Vue::Avant && self.board.divisions.iter().any(|d| d.has_schedule)
    }

    /// Refus si `l` change les équipes d'une division au calendrier généré.
    fn lock_refusal(&self, vue: Vue, l: &Liste) -> Option<String> {
        let changed = self.board.divisions.iter().find(|d| {
            let now: HashSet<Uuid> = l.division(d.rank as usize - 1).iter().copied().collect();
            vue != Vue::Avant && d.has_schedule && now != d.teams.iter().map(|t| t.season_team_id).collect()
        })?;
        Some(format!("{} a déjà un calendrier : ses équipes ne changent plus.", changed.name))
    }

    /// Une division peut être ajoutée à la liste : elle existe déjà, ou la saison n'a pas commencé.
    fn can_add(&self, l: &Liste) -> bool {
        self.not_started() || self.board.divisions.iter().any(|d| d.rank as usize == l.sizes.len() + 1)
    }

    /// Équipes ayant une place enregistrée dans cette vue.
    fn has_place(&self, vue: Vue, t: &Uuid) -> bool {
        match vue {
            Vue::Avant => self.first.saved && self.first.order.iter().any(|x| x.season_team_id == *t),
            _ => self.board.divisions.iter().flat_map(|d| &d.teams).any(|x| x.season_team_id == *t),
        }
    }

    fn placed(&self) -> bool {
        self.board.divisions.iter().any(|d| !d.teams.is_empty())
    }

    /// Liste ordonnée coupée en divisions, sans les équipes au roster incomplet (jamais plaçables) ni division vidée.
    /// Tant que la répartition n'est pas ouverte, rien ne se place : le classement est montré en entier.
    fn placeable(&self, order: impl Iterator<Item = Uuid>, sizes: &[usize]) -> Vec<Vec<Uuid>> {
        let mut order = order;
        let keep = |t: &Uuid| !self.distribution.open || !self.teams[t].small();
        let groups = sizes.iter().map(|n| order.by_ref().take(*n).filter(keep).collect::<Vec<_>>());
        groups.filter(|g| !g.is_empty()).collect()
    }

    fn initial(&self, vue: Vue, base: Base) -> Liste {
        // Un calendrier existe : tout autre ordre changerait les équipes de sa division.
        let base = if self.any_locked(vue) { Base::Enregistre } else { base };
        let first = || self.first.order.iter().map(|t| t.season_team_id);
        let groups = match (vue, &self.cmp) {
            (Vue::Avant, _) => {
                let mut order = first();
                self.first.division_sizes.iter().map(|n| order.by_ref().take(*n).collect()).collect()
            }
            (Vue::Apres, Some(c)) if base == Base::Actuel => {
                self.placeable(c.teams.iter().map(|t| t.season_team_id), &c.division_sizes)
            }
            (Vue::Apres, Some(c)) if base == Base::Prevu => self.placeable(first(), &c.division_sizes),
            _ if self.placed() => {
                let last = self.board.divisions.iter().filter(|d| !d.teams.is_empty()).map(|d| d.rank).max().unwrap_or(0);
                let mut groups = vec![vec![]; last.max(0) as usize];
                for d in self.board.divisions.iter().filter(|d| !d.teams.is_empty()) {
                    let mut ids: Vec<Uuid> = d.teams.iter().map(|t| t.season_team_id).collect();
                    // Tri stable : à défaut de classement, l'ordre alphabétique.
                    ids.sort_by_key(|t| {
                        let t = &self.teams[t];
                        let previous = t.previous.as_ref().map_or((i32::MAX, 0), |p| (p.division_rank, p.rank));
                        (t.cmp.as_ref().map_or(usize::MAX, |c| c.current_rank), previous)
                    });
                    groups[d.rank as usize - 1] = ids;
                }
                groups
            }
            _ => match self.placeable(first(), &self.first.division_sizes) {
                g if g.is_empty() => vec![vec![]; self.board.divisions.len()],
                g => g,
            },
        };
        Liste::new(groups, &self.all)
    }

    /// Range les équipes déjà placées selon `base`, sans toucher aux limites ni aux équipes à placer.
    fn sort(&self, l: &mut Liste, base: Base) {
        l.order.sort_by_key(|t| {
            self.teams[t].cmp.as_ref().map_or(usize::MAX, |c| if base == Base::Prevu { c.expected_rank } else { c.current_rank })
        });
    }

    fn title(&self, vue: Vue, k: usize) -> String {
        let default = format!("Division {}", k + 1);
        match self.board.divisions.iter().find(|d| vue != Vue::Avant && d.rank as usize == k + 1) {
            Some(d) if d.name != default => format!("{}. {}", k + 1, d.name),
            _ => default,
        }
    }

    fn confirmation(&self, vue: Vue, l: &Liste) -> Confirmation {
        let used = l.sizes.len();
        let exists = |k: usize| self.board.divisions.iter().any(|d| d.rank as usize == k + 1);
        let name = |t: &Uuid| self.teams[t].name.clone();
        Confirmation {
            divisions: (l.sizes.iter().enumerate()).map(|(k, n)| (self.title(vue, k), *n, !exists(k))).collect(),
            left_empty: self.board.divisions.iter().filter(|d| d.rank as usize > used).map(|d| d.name.clone()).collect(),
            unplaced: l.rest.iter().map(name).collect(),
            ineligible: (l.order.iter()).filter_map(|t| Some((name(t), self.teams[t].ineligible.clone()?))).collect(),
        }
    }

    /// Ce qui empêcherait la validation, avant de demander confirmation.
    fn refusal(&self, vue: Vue, l: &Liste) -> Option<String> {
        if self.overview.season.status == SeasonStatus::Draft {
            return Some("La saison est en brouillon : ouvrez les inscriptions avant d'enregistrer la répartition.".into());
        }
        if let Some(e) = self.lock_refusal(vue, l) {
            return Some(e);
        }
        let missing = (1..=l.sizes.len()).find(|r| !self.board.divisions.iter().any(|d| d.rank as usize == *r));
        if let Some(r) = missing.filter(|_| !self.not_started()) {
            return Some(format!("La saison a commencé : la division {r} ne peut plus être créée."));
        }
        let blocking = |t: &&TeamView| t.small() && !self.in_locked_division(vue, &t.id);
        let small: Vec<&str> = l.order.iter().map(|t| &self.teams[t]).filter(blocking).map(|t| t.name.as_str()).collect();
        if !small.is_empty() {
            return Some(format!("Roster de moins de {ROSTER_MIN} joueurs, à remettre « à placer » : {}.", small.join(", ")));
        }
        check_split(&l.order, &l.sizes).err().map(|e| e.to_string())
    }
}

/// Effets de la validation, à confirmer.
struct Confirmation {
    /// (nom, effectif, à créer).
    divisions: Vec<(String, usize, bool)>,
    left_empty: Vec<String>,
    unplaced: Vec<String>,
    ineligible: Vec<(String, String)>,
}

/// Ligne de la liste, dans l'ordre affiché.
enum Ligne<'a> {
    /// `fixed` : la limite ne bouge plus, l'une des deux divisions qu'elle sépare ayant son calendrier.
    Division {
        index: usize,
        title: String,
        size: usize,
        scheduled: bool,
        fixed: bool,
    },
    /// `fixed` : dans une division dont le calendrier est généré.
    Equipe {
        place: Option<usize>,
        team: &'a TeamView,
        fixed: bool,
    },
    Reste(usize),
}

#[derive(Template)]
#[template(path = "admin/seeding.html")]
struct SeedingPage<'a> {
    user: Option<Viewer>,
    crumbs: Vec<BreadcrumbItem>,
    title: &'static str,
    path: String,
    data: &'a Data,
    vue: Vue,
    liste: &'a Liste,
    lignes: Vec<Ligne<'a>>,
    editable: bool,
    /// Premier seeding figé : les équipes à placer peuvent encore y être ajoutées, et leur place corrigée.
    late: bool,
    /// Affiche un ordre qui n'est pas celui enregistré, à la suite d'un changement de l'admin.
    modified: bool,
    base: Option<Base>,
    /// Une division a son calendrier : pas de retour à un autre classement.
    locked: bool,
    can_add: bool,
    /// Commande à remettre sous le focus, et donc à l'écran, après un aller-retour : `haut:{id}`, `nom:{id}`…
    focus: String,
    version: &'a str,
    confirm: Option<Confirmation>,
    saved: bool,
    /// Équipe tardive qui vient d'être ajoutée ou déplacée.
    added: Option<&'a SeedingTeam>,
    /// Après cet ajout : semaines dont le brouillon, non publié, est à refaire.
    drafts: Vec<i32>,
    /// Divisions sans équipe alors que d'autres en ont : (id, nom, supprimable).
    empty: Vec<(Uuid, String, bool)>,
    error: Option<String>,
}

impl SeedingPage<'_> {
    fn team(&self, id: &Uuid) -> &TeamView {
        &self.data.teams[id]
    }

    fn focused(&self, op: &str, arg: &impl std::fmt::Display) -> bool {
        self.focus == format!("{op}:{arg}")
    }

    fn in_locked_division(&self, t: &Uuid) -> bool {
        self.data.in_locked_division(self.vue, t)
    }

    fn small_label(&self, t: &TeamView) -> String {
        let n = t.roster_size;
        let effect = if self.vue == Vue::Avant || !self.data.distribution.open {
            "ne jouera pas en l'état"
        } else if self.in_locked_division(&t.id) {
            "reste dans sa division, calendrier généré"
        } else {
            "pas plaçable en l'état"
        };
        format!("{n} joueur{} sur {ROSTER_MIN} : {effect}", if n > 1 { "s" } else { "" })
    }

    /// Matchs d'une équipe par groupe : (titre, texte si vide, matchs). Un groupe vide sans texte n'est pas affiché.
    fn matches<'c>(&self, c: &'c ComparedTeam) -> [(&'static str, &'static str, Vec<&'c ComparedMatch>); 3] {
        let pick = |scored: bool, unexpected: bool| {
            c.matches.iter().filter(|m| m.score.is_some() == scored && m.unexpected == unexpected).collect()
        };
        [
            ("Résultats inattendus", "Aucun : les résultats suivent le seeding.", pick(true, true)),
            ("Résultats attendus", "Aucun.", pick(true, false)),
            ("Sans résultat", "", pick(false, false)),
        ]
    }

    /// Seeding figé : équipes à ajouter, puis celles dont la place peut encore être corrigée. (id, titre, équipes).
    fn late_sections(&self) -> [(&'static str, &'static str, Vec<&SeedingTeam>); 2] {
        let first = &self.data.first;
        [
            ("ajouts", "Équipes à ajouter à la pré-saison", first.to_place.iter().collect()),
            ("corrections", "Places encore modifiables", first.order.iter().filter(|t| t.movable()).collect()),
        ]
    }

    fn place_hint(&self, t: &SeedingTeam) -> &'static str {
        if t.has_match {
            "Définitive : son premier match est déjà publié."
        } else {
            "Modifiable jusqu'à la publication de son premier match."
        }
    }

    /// Place et division provisoire d'une équipe du premier seeding : « 3e, Division 1 ».
    fn seeded_at(&self, t: &Uuid) -> String {
        let i = self.liste.order.iter().position(|x| x == t).unwrap_or(0);
        format!("{}, {}", nth(i + 1), self.data.title(self.vue, self.liste.division_of(i)))
    }

    /// Places où mettre une équipe tardive, comptées sans elle : (division, [(place dans la division, libellé)]).
    fn late_places(&self, team: &Uuid) -> Vec<(String, Vec<(String, String)>)> {
        let mut liste = self.liste.clone();
        liste.remove(*team);
        let mut start = 0;
        (liste.sizes.iter().enumerate())
            .map(|(k, &n)| {
                let mut places: Vec<(String, String)> = (0..n)
                    .map(|i| {
                        let next = &self.team(&liste.order[start + i]).name;
                        (format!("{}:{}", k + 1, i + 1), format!("{}, avant {next}", nth(start + i + 1)))
                    })
                    .collect();
                places.push((format!("{}:{}", k + 1, n + 1), format!("{}, fin de la division", nth(start + n + 1))));
                start += n;
                (self.data.title(self.vue, k), places)
            })
            .collect()
    }
}

/// « 1re », « 2e »… : une place.
fn nth(n: usize) -> String {
    if n == 1 { "1re".into() } else { format!("{n}e") }
}

fn teams_label(n: &usize) -> String {
    format!("{n} équipe{}", if *n > 1 { "s" } else { "" })
}

/// Ce qui varie d'un affichage à l'autre.
#[derive(Default)]
struct Affichage {
    version: Option<String>,
    posted: bool,
    focus: String,
    confirm: bool,
    saved: bool,
    /// `season_teams.id` de l'équipe tardive ajoutée ou déplacée.
    added: Option<Uuid>,
    drafts: Vec<i32>,
    error: Option<String>,
    status: StatusCode,
}

fn show(user: Viewer, data: &Data, vue: Vue, liste: &Liste, a: Affichage) -> Response {
    let sid = data.overview.season.id;
    let editable = data.editable(vue);
    let mut lignes = vec![];
    let mut place = 0;
    for (index, &size) in liste.sizes.iter().enumerate() {
        let scheduled = data.locked(vue, index);
        let fixed = scheduled || (index > 0 && data.locked(vue, index - 1));
        lignes.push(Ligne::Division { index, title: data.title(vue, index), size, scheduled, fixed });
        for t in &liste.order[place..place + size] {
            place += 1;
            lignes.push(Ligne::Equipe { place: Some(place), team: &data.teams[t], fixed: scheduled });
        }
    }
    lignes.push(Ligne::Reste(liste.rest.len()));
    lignes.extend(liste.rest.iter().map(|t| Ligne::Equipe { place: None, team: &data.teams[t], fixed: false }));

    let base = [Base::Actuel, Base::Prevu].into_iter().find(|b| {
        let mut sorted = liste.clone();
        data.sort(&mut sorted, *b);
        vue == Vue::Apres && sorted.order == liste.order
    });
    let empty = match vue {
        Vue::Avant => vec![],
        _ if !data.placed() => vec![],
        _ => (data.board.divisions.iter().filter(|d| d.teams.is_empty()))
            .map(|d| (d.id, d.name.clone(), !d.has_schedule && data.not_started()))
            .collect(),
    };
    let season = &data.overview.season;
    let title = if vue == Vue::Simple { "Placement des équipes" } else { "Seeding de la pré-saison" };
    let t = SeedingPage {
        user: Some(user),
        crumbs: vec![
            BreadcrumbItem::link("Admin", "/admin"),
            BreadcrumbItem::link("Saisons", "/admin/saisons"),
            BreadcrumbItem::link(&season.name, format!("/admin/saisons/{sid}")),
            BreadcrumbItem::current(if vue == Vue::Simple { "Placement" } else { "Seeding" }),
        ],
        title,
        path: format!("/admin/saisons/{sid}/placement"),
        data,
        vue,
        liste,
        lignes,
        editable,
        late: vue == Vue::Avant && data.first.frozen_at.is_some() && data.not_started(),
        modified: a.posted && editable && *liste != data.initial(vue, Base::Actuel),
        base,
        locked: data.any_locked(vue),
        can_add: data.can_add(liste),
        focus: a.focus,
        version: a.version.as_deref().unwrap_or(&data.version),
        confirm: a.confirm.then(|| data.confirmation(vue, liste)),
        saved: a.saved,
        added: a.added.and_then(|id| data.first.order.iter().find(|t| t.season_team_id == id)),
        drafts: a.drafts,
        empty,
        error: a.error,
    };
    page(a.status, &t)
}

#[derive(Deserialize)]
pub struct SeedingQuery {
    vue: Option<String>,
    base: Option<String>,
    saved: Option<String>,
    ajout: Option<String>,
}

/// GET : `vue` = avant | apres, `base` = prevu | enregistre (classement actuel par défaut).
pub async fn seeding(
    AxumState(state): AxumState<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<String>,
    Query(q): Query<SeedingQuery>,
) -> Result<Response, AppError> {
    let user = require_role(&state, &jar, &uri, Role::Admin).await?;
    let data = Data::load(&state, &id).await?;
    let vue = data.vue(q.vue.as_deref());
    let base = match q.base.as_deref() {
        Some("prevu") => Base::Prevu,
        Some("enregistre") => Base::Enregistre,
        _ => Base::Actuel,
    };
    let liste = data.initial(vue, base);
    let mut a = Affichage { saved: q.saved.is_some(), added: q.ajout.and_then(|t| t.parse().ok()), ..Default::default() };
    if a.added.is_some() {
        let weeks = preseason_weeks(&state.db, data.overview.season.id, jiff::Timestamp::now()).await?;
        a.drafts = weeks.iter().filter(|w| w.state == PreseasonWeekState::Draft && !w.over).map(|w| w.index).collect();
    }
    Ok(show(viewer_of(&state, user).await?, &data, vue, &liste, a))
}

#[derive(Default)]
struct Champs {
    vue: String,
    version: String,
    op: String,
    lines: Vec<String>,
    /// `place-{équipe}` non vides.
    places: Vec<(String, String)>,
    equipe: String,
    position: String,
}

/// POST : applique `op` à la liste envoyée. Seules `enregistrer`, `confirmer`, `inserer`, `forcer` et `annuler` écrivent.
pub async fn seeding_post(
    AxumState(state): AxumState<AppState>,
    jar: CookieJar,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<String>,
    Form(fields): Form<Vec<(String, String)>>,
) -> Result<Response, AppError> {
    let user = require_role(&state, &jar, &uri, Role::Admin).await?;
    let bad = |m: &str| AppError::status(StatusCode::BAD_REQUEST, m);
    let mut f = Champs::default();
    for (key, value) in fields {
        match key.as_str() {
            "vue" => f.vue = value,
            "version" => f.version = value,
            "op" => f.op = value,
            "l" => f.lines.push(value),
            "equipe" => f.equipe = value,
            "position" => f.position = value,
            _ => match key.strip_prefix("place-") {
                Some(team) if !value.trim().is_empty() => f.places.push((team.into(), value)),
                _ => {}
            },
        }
    }
    let by = user.id;
    let user = viewer_of(&state, user).await?;
    let data = Data::load(&state, &id).await?;
    let (db, sid, vue) = (&state.db, data.overview.season.id, data.vue(Some(&f.vue)));
    let path = format!("/admin/saisons/{sid}/placement");
    let team = |raw: &str| {
        raw.parse()
            .ok()
            .filter(|t| data.teams.contains_key(t))
            .ok_or_else(|| AppError::status(StatusCode::NOT_FOUND, "équipe introuvable"))
    };
    let refused = |error: String, status| Affichage { posted: true, error: Some(error), status, ..Default::default() };

    let (op, arg) = f.op.split_once(':').unwrap_or((&f.op, ""));
    if op == "inserer" {
        let t = team(&f.equipe)?;
        let position = f.position.split_once(':').and_then(|(d, p)| Some((d.parse().ok()?, p.parse().ok()?)));
        let (division, place) = position.ok_or_else(|| bad("Place invalide"))?;
        let r = insert_late_team(db, sid, t, division, place, Some(&f.version)).await;
        let Err(e) = r else { return Ok(Redirect::to(&format!("{path}?vue=avant&ajout={t}")).into_response()) };
        let conflict = matches!(e, Error::SeedingConflict);
        let e = svc::<()>(Err(e))?.unwrap_err();
        let a = if conflict {
            refused(
                format!("Rien n'a été modifié : {e}. Voici la version à jour, choisissez à nouveau la place."),
                StatusCode::CONFLICT,
            )
        } else {
            refused(e, StatusCode::BAD_REQUEST)
        };
        return Ok(show(user, &data, vue, &data.initial(vue, Base::Actuel), a));
    }

    // L'écran a changé de nature depuis l'affichage (seeding figé, saison commencée…) : la liste envoyée ne s'applique plus.
    if vue.as_str() != f.vue || !data.editable(vue) {
        let e = match vue {
            Vue::Apres if !data.distribution.open => format!("Rien n'a été enregistré : {}.", Error::PreseasonDistributionClosed),
            Vue::Avant if data.first.frozen_at.is_some() => format!("{}.", Error::PreseasonSeedingFrozen),
            _ => "Cette liste ne peut plus être modifiée. Voici la version enregistrée.".into(),
        };
        return Ok(show(user, &data, vue, &data.initial(vue, Base::Actuel), refused(e, StatusCode::CONFLICT)));
    }
    let (mut liste, missing) = Liste::parse(&f.lines, &data.all).ok_or_else(|| bad("Liste invalide"))?;
    let mut a = Affichage { version: Some(f.version.clone()), posted: true, ..Default::default() };
    // Formulaire tronqué, ou équipe placée depuis par un autre admin : ne pas la retirer de sa division en silence.
    let lost: Vec<&str> = missing.iter().filter(|t| data.has_place(vue, t)).map(|t| data.teams[t].name.as_str()).collect();
    if !lost.is_empty() {
        let e = format!(
            "Rien n'a été enregistré : la liste envoyée était incomplète. Équipe(s) déjà placée(s) mais absente(s), remise(s) dans « À placer » : {}.",
            lost.join(", ")
        );
        return Ok(show(user, &data, vue, &liste, refused(e, StatusCode::CONFLICT)));
    }
    let before = liste.clone();
    // Le focus revient sur la flèche utilisée, ou sur le nom de l'équipe.
    a.focus = match op {
        "haut" | "bas" => f.op.clone(),
        "placer" => f.places.first().map(|(t, _)| format!("nom:{t}")).unwrap_or_default(),
        "retirer" | "forcer" | "annuler" => format!("nom:{arg}"),
        _ => f.op.clone(),
    };
    let index = || arg.parse::<usize>().map_err(|_| bad("Division invalide"));
    match op {
        "haut" | "bas" => match arg.strip_prefix("limite-") {
            Some(k) => liste.move_limit(k.parse().map_err(|_| bad("Division invalide"))?, op == "haut"),
            None => liste.step(team(arg)?, op == "haut"),
        },
        "placer" => {
            for (t, place) in &f.places {
                let t = team(t)?;
                match place.trim().parse() {
                    Ok(p) if p > 0 => liste.place(t, p),
                    _ => (a.error, a.status) = (Some("La place est un nombre entier ≥ 1.".into()), StatusCode::BAD_REQUEST),
                }
            }
        }
        "retirer" => {
            let t = team(arg)?;
            liste.remove(t);
            liste.rest.push(t);
            liste.rest.sort_by_key(|t| data.all.iter().position(|x| x == t));
        }
        "tout-placer" => {
            let fresh = liste.order.is_empty();
            for t in liste.rest.clone().into_iter().filter(|t| vue == Vue::Avant || !data.teams[t].small()) {
                liste.place(t, usize::MAX);
            }
            if fresh {
                // Première liste : effectifs égaux, à ajuster ensuite.
                let (n, k) = (liste.order.len(), liste.sizes.len());
                liste.sizes = (0..k).map(|d| n / k + usize::from(d < n % k)).collect();
            }
        }
        "ajouter" if !data.can_add(&liste) => {
            let e = "La saison a commencé : aucune division ne peut plus être créée.";
            (a.error, a.status) = (Some(e.into()), StatusCode::BAD_REQUEST);
        }
        "ajouter" => {
            let from = (0..liste.sizes.len()).filter(|k| data.locked(vue, *k)).max().map_or(0, |k| k + 1);
            liste.add_division(from);
        }
        "supprimer" => liste.remove_division(index()?),
        "base" if vue == Vue::Apres => data.sort(&mut liste, if arg == "prevu" { Base::Prevu } else { Base::Actuel }),
        "forcer" | "annuler" => {
            let t = team(arg)?;
            let r = set_preseason_eligibility_override(db, sid, t, op == "forcer", by).await;
            let e = match r {
                // Relu pour les motifs ; la liste et l'empreinte de l'admin restent celles de son écran.
                Ok(()) => {
                    let data = Data::load(&state, &id).await?;
                    let (liste, _) = Liste::parse(&f.lines, &data.all).ok_or_else(|| bad("Liste invalide"))?;
                    return Ok(show(user, &data, vue, &liste, a));
                }
                Err(Error::RosterTooSmall { size, .. }) => {
                    format!("Roster de {size} joueur(s) : le forçage ne contourne pas le minimum de {ROSTER_MIN} joueurs.")
                }
                Err(e) => svc::<()>(Err(e))?.unwrap_err(),
            };
            (a.error, a.status) = (Some(e), StatusCode::BAD_REQUEST);
        }
        "modifier" => {}
        "valider" if vue != Vue::Avant => match data.refusal(vue, &liste) {
            Some(e) => (a.error, a.status) = (Some(e), StatusCode::BAD_REQUEST),
            None => a.confirm = true,
        },
        "enregistrer" | "confirmer" if (op == "enregistrer") == (vue == Vue::Avant) => {
            let version = Some(f.version.as_str());
            let (r, to) = if vue == Vue::Avant {
                (save_first_seeding(db, sid, &liste.order, &liste.sizes, version).await, "?vue=avant&saved=1")
            } else {
                let r = validate_second_seeding(db, sid, &liste.order, &liste.sizes, version, jiff::Timestamp::now()).await;
                (r.map(|_| ()), "?vue=apres&base=enregistre&saved=1")
            };
            match r {
                Ok(()) => return Ok(Redirect::to(&format!("{path}{to}")).into_response()),
                // Rien n'est écrasé sans le savoir : la liste reste affichée, un nouvel envoi remplace l'autre version.
                Err(e @ Error::SeedingConflict) => {
                    a = refused(
                        format!(
                            "Rien n'a été enregistré : {e}. Votre liste est conservée ci-dessous : l'enregistrer à nouveau remplacera l'autre version."
                        ),
                        StatusCode::CONFLICT,
                    );
                }
                Err(e @ Error::RosterTooSmall { .. }) => {
                    let e = data.refusal(vue, &liste).unwrap_or_else(|| e.to_string());
                    (a.error, a.status) = (Some(e), StatusCode::BAD_REQUEST);
                }
                Err(e) => (a.error, a.status) = (Some(svc::<()>(Err(e))?.unwrap_err()), StatusCode::BAD_REQUEST),
            }
        }
        _ => return Err(bad("Opération inconnue")),
    }
    if liste != before
        && let Some(e) = data.lock_refusal(vue, &liste)
    {
        liste = before;
        (a.error, a.status) = (Some(e), StatusCode::BAD_REQUEST);
    }
    Ok(show(user, &data, vue, &liste, a))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn liste(sizes: &[usize], rest: usize) -> (Liste, Vec<Uuid>) {
        let n = sizes.iter().sum::<usize>();
        let t: Vec<Uuid> = (0..n + rest).map(|i| Uuid::from_u128(i as u128)).collect();
        (Liste { order: t[..n].to_vec(), sizes: sizes.to_vec(), rest: t[n..].to_vec() }, t)
    }

    #[test]
    fn deplacer_une_equipe_ne_change_pas_les_effectifs() {
        let (mut l, t) = liste(&[2, 2], 1);
        l.step(t[2], true);
        assert_eq!((&l.order[..], &l.sizes[..]), (&[t[0], t[2], t[1], t[3]][..], &[2, 2][..]));
        l.step(t[0], true);
        l.step(t[3], false);
        l.place(t[0], 99);
        assert_eq!((&l.order[..], &l.sizes[..]), (&[t[2], t[1], t[3], t[0]][..], &[2, 2][..]));
        // Une équipe à placer agrandit la division où elle arrive ; retirée, elle la réduit.
        l.place(t[4], 2);
        assert_eq!((l.order[1], &l.sizes[..], l.rest.len()), (t[4], &[3, 2][..], 0));
        l.remove(t[3]);
        assert_eq!(l.sizes, [3, 1]);
        let (mut l, t) = liste(&[0, 0], 1);
        l.step(t[0], true);
        assert_eq!(l.sizes, [0, 1], "entre dans la dernière division");
    }

    #[test]
    fn limites_et_nombre_de_divisions() {
        let (mut l, _) = liste(&[2, 2], 0);
        for (k, up, expected) in [(1, true, [1, 3]), (1, true, [1, 3]), (1, false, [2, 2]), (0, true, [2, 2]), (2, true, [2, 2])]
        {
            l.move_limit(k, up);
            assert_eq!(l.sizes, expected);
        }
        l.add_division(0);
        assert_eq!(l.sizes, [2, 1, 1]);
        l.remove_division(1);
        l.remove_division(0);
        assert_eq!(l.sizes, [3, 1]);
        let (mut l, _) = liste(&[1], 0);
        l.add_division(0);
        assert_eq!(l.sizes, [1, 0]);
        // Une division vide n'en prend pas à sa voisine par les flèches (même règle dans admin-seeding.js).
        let (mut l, _) = liste(&[0, 3, 0], 0);
        for (k, up) in [(1, true), (2, false)] {
            l.move_limit(k, up);
            assert_eq!(l.sizes, [0, 3, 0]);
        }
        l.move_limit(1, false);
        assert_eq!(l.sizes, [1, 2, 0]);
        l.add_division(2);
        assert_eq!(l.sizes, [1, 2, 0, 0], "les divisions au calendrier généré gardent leur rang");
    }

    #[test]
    fn lecture_des_lignes() {
        let (l, t) = liste(&[1, 2], 1);
        let s = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let ids: Vec<String> = t.iter().map(Uuid::to_string).collect();
        let lines = s(&["division", &ids[0], "division", &ids[1], &ids[2], "reste", &ids[3]]);
        assert_eq!(Liste::parse(&lines, &t), Some((l.clone(), vec![])));
        assert_eq!(Liste::parse(&lines[..5], &t), Some((l, vec![t[3]])), "équipe absente : à placer, et signalée");
        for bad in [&[][..], &["reste"], &[&ids[0]], &["division", &ids[0], &ids[0]], &["division", "x"], &["reste", "division"]]
        {
            assert_eq!(Liste::parse(&s(bad), &t), None, "{bad:?}");
        }
        assert_eq!(Liste::parse(&s(&["division", &ids[3]]), &t[..3]), None, "équipe d'une autre saison");
    }
}
