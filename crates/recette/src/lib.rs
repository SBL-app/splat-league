//! Outillage de la recette « saison complète » (#95, guide `docs/recette/saison-complete.md`).
//!
//! Garde-fou : rien ne tourne si la base ne s'appelle pas `*_recette` ; hors `amorcer`, la base doit contenir une seule
//! organisation, dont le nom porte [`MARQUEUR`]. Les écritures passent par les services `splat_db` (les mêmes que le
//! site et le bot), sauf la création de l'organisation (aucun service : l'import `etl` l'insère aussi) et le décalage
//! des dates de [`avancer`], propre à la recette.
//!
//! Joueurs fictifs : snowflakes Discord inférieurs à 2^22 (horodatage nul, aucun compte réel ne peut en avoir).
//! L'outil n'agit jamais à la place d'un compte non fictif.

use anyhow::{Context, Result, anyhow, bail, ensure};
use jiff::Timestamp;
use splat_core::Side;
use splat_core::pickban::{Action, Phase, available_stages};
use splat_db::admin::{self, OrganizationSettingsPatch};
use splat_db::bot_events::Origin;
use splat_db::{
    Db, MapMode, MatchStatus, PostponementStatus, SeasonStatus, SlotStatus, Ts, WeekKind, moves, pickban, players, postponements,
    scores, slots, standings, teams,
};
use uuid::Uuid;

/// Marqueur exigé dans le nom de l'organisation de recette.
pub const MARQUEUR: &str = "[RECETTE]";
/// Suffixe exigé du nom de la base.
pub const SUFFIXE_BASE: &str = "_recette";
/// Snowflakes fictifs : `0 < id < 2^22`.
pub const LIMITE_FICTIVE: u64 = 1 << 22;
const BASE_FICTIVE: u64 = 1_000_000;

pub fn est_fictif(discord_id: &str) -> bool {
    discord_id.parse::<u64>().is_ok_and(|n| n > 0 && n < LIMITE_FICTIVE)
}

/// Refuse toute base dont le nom ne finit pas par `_recette`.
pub async fn verifier_base(db: &Db) -> Result<()> {
    let nom = sqlx::query_scalar!(r#"select current_database()::text as "nom!""#).fetch_one(db).await?;
    ensure!(
        nom.ends_with(SUFFIXE_BASE),
        "refus : la base « {nom} » n'est pas une base de recette (son nom doit finir par « {SUFFIXE_BASE} »)"
    );
    Ok(())
}

/// Base de recette vérifiée et son unique organisation.
pub struct Recette {
    pub db: Db,
    pub org: Uuid,
}

pub async fn ouvrir(db: Db) -> Result<Recette> {
    verifier_base(&db).await?;
    let orgs = sqlx::query!("select id, name from organizations").fetch_all(&db).await?;
    match orgs.as_slice() {
        [] => bail!("aucune organisation : lancez d'abord `amorcer`"),
        [o] if o.name.contains(MARQUEUR) => Ok(Recette { db, org: o.id }),
        _ => bail!("refus : la base doit contenir une seule organisation, dont le nom porte « {MARQUEUR} »"),
    }
}

// ---------------------------------------------------------------- amorcer

pub struct Amorce {
    pub guild_id: String,
    pub admin_role_id: String,
    pub staff_role_id: String,
    /// `AAAA-MM-JJ` (un lundi) ; défaut : le lundi qui suit `now` à Paris.
    pub premier_lundi: Option<String>,
}

/// Équipes fictives : (nom, joueurs). Alpha et Bravo en ont 5, pour qu'un transfert et un départ restent au-dessus du
/// minimum de 4 (`splat_core::roster::ROSTER_MIN`).
pub const EQUIPES: [(&str, u64); 7] =
    [("Alpha", 5), ("Bravo", 5), ("Charlie", 4), ("Delta", 4), ("Echo", 4), ("Foxtrot", 4), ("Golf", 4)];
/// Agents libres : ils rejoignent l'équipe que le propriétaire crée sur le site.
pub const AGENTS_LIBRES: u64 = 3;

/// Joueur fictif : snowflake, nom Discord, pseudo en jeu. `n` < 100.
fn fictif(prefixe: &str, n: u64, rang: u64) -> (String, String, String) {
    let id = BASE_FICTIVE + n;
    (id.to_string(), format!("fictif.{}{rang}", prefixe.to_lowercase()), format!("{prefixe}{rang}#{n:04}"))
}

async fn creer_fictif(db: &Db, (discord_id, nom, pseudo): &(String, String, String), now: Timestamp) -> Result<Uuid> {
    let user = standings::upsert_discord_user(db, discord_id, nom).await?;
    players::declare_in_game_name(db, user, pseudo, now).await?;
    Ok(user)
}

fn prochain_lundi(now: Timestamp) -> Result<String> {
    let jour = now.in_tz("Europe/Paris")?.date();
    Ok(jour.nth_weekday(1, jiff::civil::Weekday::Monday)?.to_string())
}

/// Organisation, ligue, saison en inscription, 2 divisions, 7 équipes fictives et 3 agents libres. S'arrête avant le
/// placement : la huitième équipe, le placement, les semaines, le calendrier et le démarrage se font sur le site.
///
/// Les services ouvrent chacun leur transaction sur le pool : l'amorçage ne peut pas tenir dans une seule. En cas
/// d'échec après la création de l'organisation, celle-ci est supprimée avec tout ce qui en dépend ([`annuler`]) :
/// la base revient vide et `amorcer` peut être relancé. Les comptes fictifs restent (création idempotente).
pub async fn amorcer(db: &Db, a: &Amorce, now: Timestamp) -> Result<Recette> {
    verifier_base(db).await?;
    let n = sqlx::query_scalar!(r#"select count(*) as "n!" from organizations"#).fetch_one(db).await?;
    ensure!(n == 0, "refus : la base contient déjà une organisation (repartir d'une base vide : docker compose down -v)");
    ensure!(!a.guild_id.is_empty() && a.guild_id.bytes().all(|b| b.is_ascii_digit()), "--guild-id : identifiant numérique");
    let nom = format!("Ligue de recette {MARQUEUR}");
    let org =
        sqlx::query_scalar!("insert into organizations (discord_guild_id, name) values ($1, $2) returning id", a.guild_id, nom)
            .fetch_one(db)
            .await?;
    match peupler(db, org, a, now).await {
        Ok(()) => Ok(Recette { db: db.clone(), org }),
        Err(e) => {
            annuler(db, org).await.context("annulation de l'amorçage")?;
            Err(e.context("amorçage annulé, base remise à vide"))
        }
    }
}

/// Supprime l'organisation et, en cascade, toutes ses données. La file `bot_events` n'a pas de cascade.
pub async fn annuler(db: &Db, org: Uuid) -> Result<()> {
    let mut tx = db.begin().await?;
    sqlx::query!("delete from bot_events where organization_id = $1", org).execute(&mut *tx).await?;
    sqlx::query!("delete from organizations where id = $1", org).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

async fn peupler(db: &Db, org: Uuid, a: &Amorce, now: Timestamp) -> Result<()> {
    let patch = OrganizationSettingsPatch {
        admin_role_id: Some(Some(a.admin_role_id.clone())),
        staff_role_id: Some(Some(a.staff_role_id.clone())),
        ..Default::default()
    };
    admin::update_organization_settings(db, org, patch).await?;
    let league = admin::create_league(db, org, "Ligue de recette").await?;
    let lundi = match &a.premier_lundi {
        Some(l) => l.clone(),
        None => prochain_lundi(now)?,
    };
    let season = admin::create_season(db, league.id, "Saison de recette", &lundi, 1).await?;
    admin::set_season_status(db, season.id, SeasonStatus::Registration).await?;
    for (rank, name) in [(1, "Division 1"), (2, "Division 2")] {
        admin::create_division(db, season.id, name, rank).await?;
    }
    for (i, (nom, joueurs)) in EQUIPES.iter().enumerate() {
        let mut ids = vec![];
        for rang in 1..=*joueurs {
            ids.push(creer_fictif(db, &fictif(nom, (i as u64 + 1) * 10 + rang, rang), now).await?);
        }
        let created = teams::create_team_for_season(db, season.id, &format!("Fictifs {nom}"), ids[0], now).await?;
        let (token, _) = teams::create_invite(db, created.season_team_id, ids[0], now).await?;
        for user in &ids[1..] {
            teams::accept_invite(db, &token, *user, now).await?;
        }
    }
    for rang in 1..=AGENTS_LIBRES {
        creer_fictif(db, &fictif("Libre", 80 + rang, rang), now).await?;
    }
    Ok(())
}

// ---------------------------------------------------------------- avancer

/// Colonnes décalées par [`avancer`] : tous les horodatages des tables propres à une organisation (filtre
/// `organization_id`), plus les pseudos des joueurs de ses rosters. Le recensement est vérifié par un test contre le
/// schéma : une nouvelle colonne doit être classée ici ou dans [`EXCLUES`].
pub const DECALEES: &[(&str, &[&str])] = &[
    ("disputes", &["created_at"]),
    ("division_staff", &["created_at"]),
    ("divisions", &["created_at"]),
    ("game_players", &["created_at"]),
    // `games.created_at` compte dans l'instant de la dernière étape du pick/ban (délais).
    ("games", &["created_at"]),
    ("imported_battles", &["created_at", "played_at"]),
    ("leagues", &["created_at"]),
    ("legacy_ids", &["created_at"]),
    (
        "matches",
        &[
            "created_at",
            "scheduled_at",
            "validation_deadline",
            "nudge_sent_at",
            "reminder_sent_at",
            // Gardes d'idempotence comparées à `scheduled_at` et `validation_deadline` : décalées avec elles.
            "schedule_announced_for",
            "score_announced_for",
        ],
    ),
    ("pickban_actions", &["at", "created_at"]),
    ("postponements", &["created_at"]),
    ("preseason_byes", &["created_at"]),
    ("preseason_challenges", &["created_at", "decided_at"]),
    ("roster_entries", &["created_at", "joined_at", "left_at"]),
    ("roster_moves", &["created_at", "decided_at"]),
    ("season_teams", &["created_at", "preseason_forced_at"]),
    ("seasons", &["created_at", "preseason_seeding_frozen_at"]),
    ("slot_proposals", &["created_at", "starts_at"]),
    ("team_invites", &["created_at", "expires_at"]),
    ("teams", &["created_at"]),
    ("week_games", &["created_at"]),
    ("week_pools", &["created_at"]),
    ("weeks", &["created_at", "starts_at", "ends_at", "announced_at", "standings_posted_at", "drafted_at", "published_at"]),
    // Sans `organization_id` : seulement les joueurs des rosters de l'organisation (pseudo valable à la date du match).
    ("in_game_names", &["created_at", "valid_from"]),
];

/// Dates civiles recalées par semaines entières (pas décalées à la seconde) : voir [`avancer`].
pub const RECALEES: &[(&str, &str)] = &[("seasons", "first_monday")];

/// Colonnes de date jamais décalées, avec la raison.
pub const EXCLUES: &[(&str, &str, &str)] = &[
    ("bot_events", "created_at", "file site -> bot, pas une date de saison"),
    ("bot_events", "available_at", "file site -> bot : la décaler n'avancerait que des réessais"),
    ("bot_events", "processed_at", "file site -> bot"),
    ("bot_events", "failed_at", "file site -> bot"),
    ("organizations", "created_at", "aucun effet sur la saison"),
    ("users", "created_at", "compte, aucun effet sur la saison"),
    ("users", "pickban_help_shown_at", "aide du pick/ban montrée une fois par compte"),
    ("nintendo_links", "created_at", "aucun effet sur la saison"),
    ("_sqlx_migrations", "installed_on", "migrations"),
    ("seasons", "preseason_first_monday", "date civile (un lundi), pré-saison hors scénario"),
];

const SEMAINE: i64 = 7 * 86_400;

/// Saison dont les semaines de playoffs ne suivraient pas le calendrier décalé.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Desalignee {
    pub saison: String,
    /// Décalage supplémentaire (secondes, < 7 jours) qui ramène le décalage cumulé à un multiple de 7 jours.
    pub a_avancer: i64,
}

/// `start_playoffs` (`crates/db/src/playoffs.rs`) place les semaines de playoffs à `first_monday` + (index − 1)
/// semaines. Pour qu'elles suivent les semaines décalées, `first_monday` est recalé (si `recaler`) sur le lundi dont la
/// semaine 1 théorique est la plus proche de la semaine 1 réelle, par semaines entières. Reste un écart si le décalage
/// cumulé n'est pas un multiple de 7 jours : il est renvoyé, saison par saison.
async fn alignement(conn: &mut sqlx::PgConnection, org: Uuid, recaler: bool) -> Result<Vec<Desalignee>> {
    let saisons = sqlx::query!(
        r#"select s.id, s.name, s.first_monday::text as "lundi!", o.timezone,
                  (select min(w.starts_at) from weeks w join divisions d on d.id = w.division_id
                   where d.season_id = s.id and d.kind = 'division' and w.index = 1) as "debut: Ts"
           from seasons s join organizations o on o.id = s.organization_id where s.organization_id = $1"#,
        org
    )
    .fetch_all(&mut *conn)
    .await?;
    let theorique = |lundi: &str, tz: &str| -> Result<Timestamp> {
        let w = splat_core::time::build_season_weeks(lundi, 1, 0, tz).map_err(|e| anyhow!("{e}"))?;
        Ok(w.first().context("aucune semaine")?.starts_at)
    };
    let mut out = vec![];
    for s in saisons {
        let Some(debut) = s.debut else { continue };
        let delta = theorique(&s.lundi, &s.timezone)?.duration_since(debut.to_jiff()).as_secs();
        let semaines = (delta as f64 / SEMAINE as f64).round() as i32;
        let mut lundi = s.lundi.clone();
        if recaler && semaines != 0 {
            lundi = sqlx::query_scalar!(
                r#"update seasons set first_monday = first_monday - 7 * $2::int where id = $1 returning first_monday::text as "l!""#,
                s.id,
                semaines
            )
            .fetch_one(&mut *conn)
            .await?;
        }
        let reste = theorique(&lundi, &s.timezone)?.duration_since(debut.to_jiff()).as_secs();
        if reste != 0 {
            out.push(Desalignee { saison: s.name, a_avancer: (-reste).rem_euclid(SEMAINE) });
        }
    }
    Ok(out)
}

/// Saisons dont les playoffs seraient décalées si on les générait maintenant.
pub async fn desalignees(r: &Recette) -> Result<Vec<Desalignee>> {
    alignement(&mut *r.db.acquire().await?, r.org, false).await
}

/// Décale vers le passé toutes les dates de [`DECALEES`] de l'organisation et recale `first_monday` ([`RECALEES`]),
/// en une transaction : pour le site et le bot, `secondes` se sont écoulées. Renvoie le nombre de lignes modifiées et
/// les saisons dont les playoffs ne suivraient pas le calendrier (décalage cumulé non multiple de 7 jours).
pub async fn avancer(r: &Recette, secondes: i64) -> Result<(u64, Vec<Desalignee>)> {
    ensure!(secondes > 0, "le décalage doit être positif (on n'avance que vers le futur)");
    let mut tx = r.db.begin().await?;
    let mut lignes = 0;
    for (table, colonnes) in DECALEES {
        let set: Vec<String> = colonnes.iter().map(|c| format!("{c} = {c} - make_interval(secs => $1)")).collect();
        let filtre = if *table == "in_game_names" {
            "user_id in (select user_id from roster_entries where organization_id = $2)"
        } else {
            "organization_id = $2"
        };
        // Noms de tables et colonnes : constantes de ce fichier, jamais une entrée utilisateur.
        let sql = format!("update {table} set {} where {filtre}", set.join(", "));
        lignes +=
            sqlx::query(sqlx::AssertSqlSafe(sql)).bind(secondes as f64).bind(r.org).execute(&mut *tx).await?.rows_affected();
    }
    let desalignees = alignement(&mut tx, r.org, true).await?;
    tx.commit().await?;
    Ok((lignes, desalignees))
}

/// Décalage qui fait commencer la semaine `index` (saison en cours, la plus précoce des divisions) une minute avant
/// `now`. Erreur si elle a déjà commencé.
pub async fn secondes_jusqu_a_semaine(r: &Recette, index: i32, now: Timestamp) -> Result<i64> {
    let debut = sqlx::query_scalar!(
        r#"select min(w.starts_at) as "debut: Ts" from weeks w join divisions d on d.id = w.division_id
           join seasons s on s.id = d.season_id
           where w.organization_id = $1 and d.kind = 'division' and s.status = 'running' and w.index = $2"#,
        r.org,
        index
    )
    .fetch_one(&r.db)
    .await?
    .ok_or_else(|| anyhow!("aucune semaine {index} dans une saison en cours"))?;
    let secondes = debut.to_jiff().duration_since(now).as_secs() + 60;
    ensure!(secondes > 60, "la semaine {index} a déjà commencé");
    Ok(secondes)
}

// ---------------------------------------------------------------- matchs

struct Tete {
    status: MatchStatus,
    a: Uuid,
    b: Uuid,
    nom_a: String,
    nom_b: String,
    reported_by: Option<Uuid>,
    map_mode: MapMode,
}

impl Tete {
    fn equipe(&self, side: Side) -> Uuid {
        if side == Side::A { self.a } else { self.b }
    }
}

async fn tete(r: &Recette, match_id: Uuid) -> Result<Tete> {
    sqlx::query_as!(
        Tete,
        r#"select m.status as "status: MatchStatus", m.team_a_id as a, m.team_b_id as b, ta.name as nom_a,
                  tb.name as nom_b, m.reported_by, w.map_mode as "map_mode: MapMode"
           from matches m join weeks w on w.id = m.week_id
           join season_teams sa on sa.id = m.team_a_id join teams ta on ta.id = sa.team_id
           join season_teams sb on sb.id = m.team_b_id join teams tb on tb.id = sb.team_id
           where m.id = $1 and m.organization_id = $2"#,
        match_id,
        r.org
    )
    .fetch_optional(&r.db)
    .await?
    .ok_or_else(|| anyhow!("match {match_id} introuvable dans l'organisation de recette"))
}

/// Capitaines actifs : (utilisateur, snowflake), du plus ancien au plus récent.
async fn capitaines(r: &Recette, season_team_id: Uuid) -> Result<Vec<(Uuid, String)>> {
    let rows = sqlx::query!(
        "select u.id, u.discord_id from roster_entries re join users u on u.id = re.user_id
         where re.season_team_id = $1 and re.organization_id = $2 and re.is_captain and re.left_at is null
         order by re.joined_at",
        season_team_id,
        r.org
    )
    .fetch_all(&r.db)
    .await?;
    Ok(rows.into_iter().map(|c| (c.id, c.discord_id)).collect())
}

/// Premier capitaine fictif de l'équipe : jamais un compte réel.
async fn capitaine_fictif(r: &Recette, season_team_id: Uuid) -> Result<Uuid> {
    capitaines(r, season_team_id)
        .await?
        .into_iter()
        .find(|(_, d)| est_fictif(d))
        .map(|(u, _)| u)
        .ok_or_else(|| anyhow!("aucun capitaine fictif dans cette équipe : cette action revient au propriétaire"))
}

async fn a_un_capitaine_reel(r: &Recette, season_team_id: Uuid) -> Result<bool> {
    Ok(capitaines(r, season_team_id).await?.iter().any(|(_, d)| !est_fictif(d)))
}

/// Côté joué par l'outil : `--equipe` si donnée, sinon le seul côté sans capitaine réel.
async fn cote_fictif(r: &Recette, t: &Tete, equipe: Option<&str>) -> Result<Side> {
    if let Some(nom) = equipe {
        return match nom.trim().to_lowercase() {
            n if n == t.nom_a.to_lowercase() => Ok(Side::A),
            n if n == t.nom_b.to_lowercase() => Ok(Side::B),
            _ => bail!("« {nom} » ne joue pas ce match ({} vs {})", t.nom_a, t.nom_b),
        };
    }
    match (a_un_capitaine_reel(r, t.a).await?, a_un_capitaine_reel(r, t.b).await?) {
        (true, false) => Ok(Side::B),
        (false, true) => Ok(Side::A),
        _ => bail!("précisez --equipe : {} ou {}", t.nom_a, t.nom_b),
    }
}

/// Côté dont `user` est capitaine actif.
async fn cote_de(r: &Recette, t: &Tete, user: Uuid) -> Result<Option<Side>> {
    if capitaines(r, t.a).await?.iter().any(|(u, _)| *u == user) {
        return Ok(Some(Side::A));
    }
    Ok(capitaines(r, t.b).await?.iter().any(|(u, _)| *u == user).then_some(Side::B))
}

/// `"4-2"` (manches de l'équipe A puis de l'équipe B) → vainqueurs des manches 1..n : le perdant gagne les premières.
pub fn manches(score: &str) -> Result<Vec<Side>> {
    let (a, b) = score.split_once('-').ok_or_else(|| anyhow!("score attendu : A-B, par exemple 4-2"))?;
    let (a, b): (usize, usize) = (a.trim().parse()?, b.trim().parse()?);
    let (gagnant, perdues) = match (a, b) {
        (4, b) if b < 4 => (Side::A, b),
        (a, 4) if a < 4 => (Side::B, a),
        _ => bail!("score invalide « {score} » : une équipe a 4 manches, l'autre de 0 à 3"),
    };
    Ok([vec![gagnant.other(); perdues], vec![gagnant; 4]].concat())
}

fn numerotees(vainqueurs: &[Side]) -> Vec<(i32, Side)> {
    vainqueurs.iter().enumerate().map(|(i, s)| (i as i32 + 1, *s)).collect()
}

/// Matchs des saisons en cours, une ligne par match.
pub async fn lister_matchs(r: &Recette) -> Result<Vec<String>> {
    let rows = sqlx::query!(
        r#"select m.id, d.rank, w.index, w.kind as "kind: WeekKind", w.map_mode as "map_mode: MapMode",
                  m.status as "status: MatchStatus", m.scheduled_at as "scheduled_at: Ts", ta.name as a, tb.name as b
           from matches m join divisions d on d.id = m.division_id join seasons s on s.id = d.season_id
           join weeks w on w.id = m.week_id
           join season_teams sa on sa.id = m.team_a_id join teams ta on ta.id = sa.team_id
           join season_teams sb on sb.id = m.team_b_id join teams tb on tb.id = sb.team_id
           where m.organization_id = $1 and d.kind = 'division' and s.status = 'running'
           order by d.rank, w.index, ta.name"#,
        r.org
    )
    .fetch_all(&r.db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|m| {
            let heure = m.scheduled_at.map(|t| t.to_jiff().to_string()).unwrap_or_default();
            format!(
                "D{} S{} {:?}/{:?}  {} vs {}  [{:?}] {heure}  {}",
                m.rank, m.index, m.kind, m.map_mode, m.a, m.b, m.status, m.id
            )
        })
        .collect())
}

// ---------------------------------------------------------------- actions des joueurs fictifs

/// Le capitaine fictif propose un créneau dans `minutes` (comme sur le site : le bot le poste dans le fil).
pub async fn proposer_creneau(r: &Recette, match_id: Uuid, minutes: i64, equipe: Option<&str>, now: Timestamp) -> Result<()> {
    let t = tete(r, match_id).await?;
    let user = capitaine_fictif(r, t.equipe(cote_fictif(r, &t, equipe).await?)).await?;
    let debut = now + jiff::SignedDuration::from_mins(minutes);
    slots::propose_slot(&r.db, match_id, user, debut, now, Origin::Site).await?;
    Ok(())
}

/// Le capitaine fictif adverse accepte le dernier créneau ouvert.
pub async fn accepter_creneau(r: &Recette, match_id: Uuid, now: Timestamp) -> Result<()> {
    let t = tete(r, match_id).await?;
    let slot = slots::match_slots(&r.db, match_id)
        .await?
        .into_iter()
        .find(|s| s.status == SlotStatus::Open)
        .ok_or_else(|| anyhow!("aucun créneau ouvert sur ce match"))?;
    let auteur = cote_de(r, &t, slot.proposed_by).await?.ok_or_else(|| anyhow!("l'auteur du créneau n'est plus capitaine"))?;
    let user = capitaine_fictif(r, t.equipe(auteur.other())).await?;
    slots::accept_slot(&r.db, slot.id, user, now, Origin::Site).await?;
    Ok(())
}

/// Le capitaine fictif saisit le score (cartes imposées) ; `score` = manches de l'équipe A puis B.
pub async fn saisir_score(r: &Recette, match_id: Uuid, score: &str, equipe: Option<&str>, now: Timestamp) -> Result<()> {
    let t = tete(r, match_id).await?;
    let user = capitaine_fictif(r, t.equipe(cote_fictif(r, &t, equipe).await?)).await?;
    scores::submit_score(&r.db, match_id, user, &numerotees(&manches(score)?), now).await?;
    Ok(())
}

/// Le capitaine fictif de l'équipe opposée à l'auteur du score le valide.
pub async fn confirmer_score(r: &Recette, match_id: Uuid, now: Timestamp) -> Result<()> {
    let t = tete(r, match_id).await?;
    let reporter = t.reported_by.ok_or_else(|| anyhow!("aucun score saisi sur ce match"))?;
    let equipe = scores::reporter_team(&mut *r.db.acquire().await?, reporter, t.a, t.b)
        .await?
        .ok_or_else(|| anyhow!("auteur du score hors des deux équipes"))?;
    let user = capitaine_fictif(r, if equipe == t.a { t.b } else { t.a }).await?;
    scores::confirm_score(&r.db, match_id, user, now).await?;
    Ok(())
}

/// Le capitaine fictif adverse accepte le report demandé.
pub async fn accepter_report(r: &Recette, match_id: Uuid) -> Result<()> {
    let t = tete(r, match_id).await?;
    let p = postponements::postponements_of_match(&r.db, match_id)
        .await?
        .into_iter()
        .find(|p| p.status == PostponementStatus::PendingTeam)
        .ok_or_else(|| anyhow!("aucun report en attente de l'équipe adverse"))?;
    let user = capitaine_fictif(r, if p.season_team_id == t.a { t.b } else { t.a }).await?;
    postponements::respond_to_postponement(&r.db, p.id, user, true).await?;
    Ok(())
}

/// Joueur fictif d'après son pseudo en jeu (`Alpha2#0012`).
async fn joueur_fictif(r: &Recette, pseudo: &str) -> Result<Uuid> {
    let rows = sqlx::query!(
        "select distinct u.id, u.discord_id from users u join in_game_names n on n.user_id = u.id where lower(n.name) = lower($1)",
        pseudo.trim()
    )
    .fetch_all(&r.db)
    .await?;
    match rows.as_slice() {
        [u] if est_fictif(&u.discord_id) => Ok(u.id),
        [_] => bail!("refus : « {pseudo} » n'est pas un joueur fictif"),
        [] => bail!("aucun joueur au pseudo « {pseudo} »"),
        _ => bail!("plusieurs joueurs ont porté le pseudo « {pseudo} »"),
    }
}

/// Le joueur fictif répond à la demande d'ajout ou de transfert qui l'attend.
pub async fn repondre_transfert(r: &Recette, pseudo: &str, accepter: bool, now: Timestamp) -> Result<()> {
    let user = joueur_fictif(r, pseudo).await?;
    let m = moves::moves_for_player(&r.db, user).await?.into_iter().next().ok_or_else(|| anyhow!("aucune demande en attente"))?;
    moves::respond_to_move(&r.db, m.id, user, accepter, now).await?;
    Ok(())
}

/// Le joueur fictif demande à quitter son équipe de la saison en cours (validation du staff ensuite).
pub async fn quitter_equipe(r: &Recette, pseudo: &str, now: Timestamp) -> Result<()> {
    let user = joueur_fictif(r, pseudo).await?;
    let (mine, _) = teams::my_teams(&r.db, user, r.org).await?;
    let equipe = mine.iter().find(|t| t.season_status == SeasonStatus::Running).context("aucune équipe en saison en cours")?;
    moves::request_leave(&r.db, equipe.season_team_id, user, user, now).await?;
    Ok(())
}

/// Le joueur fictif accepte un lien d'invitation (URL `/invitations/<jeton>` ou jeton seul).
pub async fn rejoindre(r: &Recette, invitation: &str, pseudo: &str, now: Timestamp) -> Result<()> {
    let user = joueur_fictif(r, pseudo).await?;
    let jeton = invitation.trim().trim_end_matches('/').rsplit('/').next().unwrap_or_default();
    teams::accept_invite(&r.db, jeton, user, now).await?;
    Ok(())
}

fn premiere(state: &splat_core::pickban::PickBanState) -> Result<String> {
    available_stages(state).first().cloned().context("aucune carte disponible")
}

/// Joue un match entre deux équipes fictives jusqu'au score validé : créneau dans une minute, manches (ou pick/ban
/// complet, première carte disponible à chaque ban et pick), validation adverse. Reprend où le match en est.
pub async fn jouer(r: &Recette, match_id: Uuid, score: &str, now: Timestamp) -> Result<()> {
    let plan = manches(score)?;
    let t = tete(r, match_id).await?;
    if a_un_capitaine_reel(r, t.a).await? || a_un_capitaine_reel(r, t.b).await? {
        bail!("refus : un compte réel est capitaine dans ce match, jouez-le vous-même");
    }
    let (ua, ub) = (capitaine_fictif(r, t.a).await?, capitaine_fictif(r, t.b).await?);
    let db = &r.db;
    if t.status == MatchStatus::Unscheduled {
        let slot = slots::propose_slot(db, match_id, ua, now + jiff::SignedDuration::from_mins(1), now, Origin::Site).await?;
        slots::accept_slot(db, slot, ub, now, Origin::Site).await?;
    }
    let status = tete(r, match_id).await?.status;
    match (status, t.map_mode) {
        (MatchStatus::Scheduled, MapMode::Imposed) => scores::submit_score(db, match_id, ua, &numerotees(&plan), now).await?,
        (MatchStatus::Scheduled | MatchStatus::InProgress, MapMode::Pickban) => {
            if status == MatchStatus::Scheduled {
                pickban::start_pickban_match(db, match_id, ua, now).await?;
            }
            loop {
                let (state, _) = pickban::pickban_state(db, match_id).await?;
                let (by, action) = match &state.phase {
                    Phase::AwaitingResult { game, .. } => {
                        let winner = if *game == 0 { Side::A } else { plan[(*game - 1) as usize] };
                        (Side::A, Action::Result { winner })
                    }
                    Phase::Ban { by, .. } => (*by, Action::Ban { by: *by, stage: premiere(&state)? }),
                    Phase::Pick { by, .. } => (*by, Action::Pick { by: *by, stage: premiere(&state)? }),
                    Phase::Done { .. } => break,
                };
                pickban::record_pickban_step(db, match_id, if by == Side::A { ua } else { ub }, action, now).await?;
            }
        }
        (MatchStatus::AwaitingValidation, _) => {}
        (s, _) => bail!("match au statut {s:?} : rien à jouer"),
    }
    confirmer_score(r, match_id, now).await
}
