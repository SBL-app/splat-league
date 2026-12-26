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
use jiff::civil::Date;
use jiff::{Timestamp, ToSpan};
use splat_core::Side;
use splat_core::pickban::{Action, Phase, available_stages};
use splat_db::admin::{self, OrganizationSettingsPatch};
use splat_db::bot_events::Origin;
use splat_db::{
    Db, DivisionKind, MapMode, MatchStatus, PostponementStatus, SeasonKind, SeasonStatus, SlotStatus, Ts, WeekKind, moves,
    pickban, players, postponements, preseason_challenges, scores, slots, standings, teams,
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
    /// `AAAA-MM-JJ` (un lundi), début de la saison régulière ; défaut : le lundi qui suit `now` à Paris, ou la fin de la
    /// pré-saison qui commence ce lundi-là.
    pub premier_lundi: Option<String>,
    /// Durée de la pré-saison, en semaines ; `None` : pas de pré-saison.
    pub pre_saison: Option<i32>,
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

fn prochain_lundi(now: Timestamp) -> Result<Date> {
    let jour = now.in_tz("Europe/Paris")?.date();
    Ok(jour.nth_weekday(1, jiff::civil::Weekday::Monday)?)
}

/// À vérifier avant toute écriture.
fn verifier_duree(semaines: i32) -> Result<()> {
    let max = splat_db::preseason::PRESEASON_MAX_ROUNDS;
    ensure!((1..=max).contains(&semaines), "--pre-saison : durée comprise entre 1 et {max} semaines");
    Ok(())
}

/// Saison en inscription. Avec une pré-saison, celle-ci précède immédiatement la saison régulière et aucune division n'est
/// créée : la validation du second seeding s'en charge.
async fn creer_saison(
    db: &Db,
    league: Uuid,
    nom: &str,
    premier_lundi: Option<&str>,
    pre_saison: Option<i32>,
    now: Timestamp,
) -> Result<Uuid> {
    let lundi: Date = match premier_lundi {
        Some(l) => l.parse().context("--premier-lundi : date attendue (AAAA-MM-JJ)")?,
        None => prochain_lundi(now)?.checked_add(pre_saison.unwrap_or(0).weeks())?,
    };
    let season = admin::create_season(db, league, nom, &lundi.to_string(), 1, pre_saison).await?.id;
    admin::set_season_status(db, season, SeasonStatus::Registration).await?;
    if pre_saison.is_none() {
        for (rank, name) in [(1, "Division 1"), (2, "Division 2")] {
            admin::create_division(db, season, name, rank).await?;
        }
    }
    Ok(season)
}

/// Organisation, ligue, saison en inscription (2 divisions, ou une pré-saison), 7 équipes fictives et 3 agents libres.
/// S'arrête avant le placement : la huitième équipe, le placement, les semaines, le calendrier et le démarrage se font sur
/// le site.
///
/// Les services ouvrent chacun leur transaction sur le pool : l'amorçage ne peut pas tenir dans une seule. En cas
/// d'échec après la création de l'organisation, celle-ci est supprimée avec tout ce qui en dépend ([`annuler`]) :
/// la base revient vide et `amorcer` peut être relancé. Les comptes fictifs restent (création idempotente).
pub async fn amorcer(db: &Db, a: &Amorce, now: Timestamp) -> Result<Recette> {
    verifier_base(db).await?;
    a.pre_saison.map(verifier_duree).transpose()?;
    let n = sqlx::query_scalar!(r#"select count(*) as "n!" from organizations"#).fetch_one(db).await?;
    ensure!(
        n == 0,
        "refus : la base contient déjà une organisation (`nouvelle-saison` en ajoute une sans rien perdre ; `docker compose down -v` efface tout)"
    );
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
    let season = creer_saison(db, league.id, "Saison de recette", a.premier_lundi.as_deref(), a.pre_saison, now).await?;
    for (i, (nom, joueurs)) in EQUIPES.iter().enumerate() {
        let mut ids = vec![];
        for rang in 1..=*joueurs {
            ids.push(creer_fictif(db, &fictif(nom, (i as u64 + 1) * 10 + rang, rang), now).await?);
        }
        let created = teams::create_team_for_season(db, season, &format!("Fictifs {nom}"), ids[0], None, now).await?;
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

/// Sur une base déjà amorcée : nouvelle saison en inscription, avec une pré-saison de `semaines` semaines dès lundi
/// prochain, où les équipes fictives se réinscrivent avec leur roster actuel. Rien n'est supprimé. Renvoie son nom et
/// celui des équipes réinscrites. Un échec en cours de route laisse la saison incomplète, à ignorer.
pub async fn nouvelle_saison(r: &Recette, semaines: i32, now: Timestamp) -> Result<(String, Vec<String>)> {
    verifier_duree(semaines)?;
    let ligue = sqlx::query!(
        r#"select l.id, (select count(*) from seasons s where s.league_id = l.id and s.kind = 'season') as "saisons!"
           from leagues l where l.organization_id = $1 order by l.created_at limit 1"#,
        r.org
    )
    .fetch_optional(&r.db)
    .await?
    .context("aucune ligue")?;
    let nom = format!("Saison de recette {}", ligue.saisons + 1);
    let season = creer_saison(&r.db, ligue.id, &nom, None, Some(semaines), now).await?;
    Ok((nom, inscrire_fictives(r, season, usize::MAX, now).await?))
}

/// Réinscrit dans `season` au plus `max` équipes fictives (ordre alphabétique) avec leur roster actuel. Une équipe déjà
/// inscrite est ignorée. Renvoie les noms des équipes inscrites.
async fn inscrire_fictives(r: &Recette, season: Uuid, max: usize, now: Timestamp) -> Result<Vec<String>> {
    // Dernière inscription de chaque équipe.
    let equipes = sqlx::query!(
        r#"select id as "id!", name as "name!", season_team_id as "season_team_id!" from (
             select distinct on (t.id) t.id, t.name, st.id as season_team_id
             from teams t join season_teams st on st.team_id = t.id join seasons s on s.id = st.season_id
             where t.organization_id = $1
               and not exists (select 1 from season_teams x where x.team_id = t.id and x.season_id = $2)
             order by t.id, (s.kind = 'season' and (select kind from seasons where id = $2) = 'season') desc,
                      s.first_monday desc, st.created_at desc) d
           order by name"#,
        r.org,
        season
    )
    .fetch_all(&r.db)
    .await?;
    let mut inscrites = vec![];
    for e in equipes {
        if inscrites.len() == max {
            break;
        }
        // Équipe du propriétaire ou sans capitaine : pas à l'outil d'agir.
        let Ok(capitaine) = capitaine_fictif(r, e.season_team_id).await else { continue };
        teams::register_team_for_season(&r.db, e.id, season, capitaine, true, None, now).await.with_context(|| e.name.clone())?;
        inscrites.push(e.name);
    }
    Ok(inscrites)
}

/// Inscrit au plus `max` équipes fictives au tournoi ouvert aux inscriptions (créé sur le site ; le plus récent s'il y en
/// a plusieurs). Renvoie son nom et celui des équipes inscrites.
pub async fn inscrire_tournoi(r: &Recette, max: Option<usize>, now: Timestamp) -> Result<(String, Vec<String>)> {
    let tournoi = sqlx::query!(
        "select id, name from seasons where organization_id = $1 and kind = 'tournament' and status = 'registration'
         order by created_at desc limit 1",
        r.org
    )
    .fetch_optional(&r.db)
    .await?
    .context("aucun tournoi ouvert aux inscriptions : créez-le sur le site et ouvrez ses inscriptions")?;
    let equipes = inscrire_fictives(r, tournoi.id, max.unwrap_or(usize::MAX), now).await?;
    Ok((tournoi.name, equipes))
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
    ("legacy_claims", &["created_at", "decided_at"]),
    ("legacy_roster", &["created_at"]),
    ("historical_standings", &["created_at"]),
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
    ("registration_links", &["created_at", "expires_at", "used_at"]),
    ("roster_entries", &["created_at", "joined_at", "left_at"]),
    ("roster_moves", &["created_at", "decided_at"]),
    ("season_teams", &["created_at", "preseason_forced_at", "preseason_min_warned_at"]),
    ("seasons", &["created_at", "preseason_seeding_frozen_at", "starts_at"]),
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
pub const RECALEES: &[(&str, &str)] = &[("seasons", "first_monday"), ("seasons", "preseason_first_monday")];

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
];

const SEMAINE: i64 = 7 * 86_400;

/// Saison dont les semaines recalculées depuis un premier lundi (durée de la pré-saison modifiée) ne suivraient pas
/// le calendrier décalé.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Desalignee {
    pub saison: String,
    /// Décalage supplémentaire (secondes, < 7 jours) qui ramène le décalage cumulé à un multiple de 7 jours.
    pub a_avancer: i64,
}

/// `set_preseason_config` replace les semaines de pré-saison depuis `preseason_first_monday`. Pour
/// qu'elles suivent les semaines décalées, ces deux lundis sont recalés ensemble (si `recaler`), par semaines entières,
/// d'après la semaine 1 des divisions ou, avant leur calendrier, celle de la pré-saison : sa position théorique devient la
/// plus proche de la réelle. Reste un écart si le décalage cumulé n'est pas un multiple de 7 jours : il est renvoyé,
/// saison par saison. Un tournoi n'a pas de lundi à recaler.
async fn alignement(conn: &mut sqlx::PgConnection, org: Uuid, recaler: bool) -> Result<Vec<Desalignee>> {
    let saisons = sqlx::query!(
        r#"select distinct on (s.id) s.id, s.name, o.timezone, w.starts_at as "debut: Ts",
                  case d.kind when 'division' then s.first_monday else s.preseason_first_monday end::text as "lundi!"
           from seasons s join organizations o on o.id = s.organization_id
           join divisions d on d.season_id = s.id join weeks w on w.division_id = d.id and w.index = 1
           where s.organization_id = $1 and s.kind = 'season' order by s.id, d.kind = 'division' desc, w.starts_at"#,
        org
    )
    .fetch_all(&mut *conn)
    .await?;
    let theorique = |lundi: Date, tz: &str| -> Result<Timestamp> {
        let w = splat_core::time::build_season_weeks(&lundi.to_string(), 1, 0, tz).map_err(|e| anyhow!("{e}"))?;
        Ok(w.first().context("aucune semaine")?.starts_at)
    };
    let mut out = vec![];
    for s in saisons {
        let (debut, mut lundi) = (s.debut.to_jiff(), s.lundi.parse::<Date>()?);
        let delta = theorique(lundi, &s.timezone)?.duration_since(debut).as_secs();
        let semaines = (delta as f64 / SEMAINE as f64).round() as i32;
        if recaler && semaines != 0 {
            sqlx::query!(
                "update seasons set first_monday = first_monday - 7 * $2::int,
                        preseason_first_monday = preseason_first_monday - 7 * $2::int where id = $1",
                s.id,
                semaines
            )
            .execute(&mut *conn)
            .await?;
            lundi = lundi.checked_sub(semaines.weeks())?;
        }
        let reste = theorique(lundi, &s.timezone)?.duration_since(debut).as_secs();
        // Une heure d'écart au plus : changement d'heure entre deux lundis, sans conséquence en recette.
        if reste.abs() > 3600 {
            out.push(Desalignee { saison: s.name, a_avancer: (-reste).rem_euclid(SEMAINE) });
        }
    }
    Ok(out)
}

/// Saisons dont les semaines seraient décalées si on les recalculait maintenant : voir [`Desalignee`].
pub async fn desalignees(r: &Recette) -> Result<Vec<Desalignee>> {
    alignement(&mut *r.db.acquire().await?, r.org, false).await
}

/// Décale vers le passé toutes les dates de [`DECALEES`] de l'organisation et recale les premiers lundis ([`RECALEES`]),
/// en une transaction : pour le site et le bot, `secondes` se sont écoulées. Renvoie le nombre de lignes modifiées et
/// les saisons désalignées (décalage cumulé non multiple de 7 jours).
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

/// Décalage qui amène dans la semaine `index` des divisions (saison en cours) ou de la pré-saison. Erreur si aucune n'est à
/// venir. Les tours d'un tournoi ne sont pas des semaines : ils ne comptent pas.
///
/// Divisions : la semaine a commencé une minute plus tôt. Pré-saison : nombre entier de semaines, donc même jour et même
/// heure qu'aujourd'hui dans la semaine visée. Les semaines restent ainsi calées sur de vrais lundis, et la durée de la
/// pré-saison peut changer sans les déplacer.
pub async fn secondes_jusqu_a_semaine(r: &Recette, kind: DivisionKind, index: i32, now: Timestamp) -> Result<i64> {
    let debut = sqlx::query_scalar!(
        r#"select min(w.starts_at) as "debut: Ts" from weeks w join divisions d on d.id = w.division_id
           join seasons s on s.id = d.season_id
           where w.organization_id = $1 and s.kind = 'season' and d.kind = $3 and w.index = $2 and w.starts_at > $4
             and (s.status = 'running' or (d.kind = 'preseason' and s.status = 'registration'))"#,
        r.org,
        index,
        kind as DivisionKind,
        splat_db::ts(now) as Ts
    )
    .fetch_one(&r.db)
    .await?
    .ok_or_else(|| match kind {
        DivisionKind::Division => anyhow!("aucune semaine {index} à venir dans une saison en cours"),
        DivisionKind::Preseason => {
            anyhow!("aucune semaine {index} de pré-saison à venir : créez les semaines sur le site, ou elle a déjà commencé")
        }
    })?;
    let secondes = debut.to_jiff().duration_since(now).as_secs();
    Ok(match kind {
        DivisionKind::Division => secondes + 60,
        DivisionKind::Preseason => (secondes / SEMAINE + 1) * SEMAINE,
    })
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

/// Premier capitaine d'une équipe fictive : seul passage par lequel l'outil agit pour une équipe. Refuse une équipe dont un
/// compte réel est capitaine, même si un agent libre l'est aussi.
async fn capitaine_fictif(r: &Recette, season_team_id: Uuid) -> Result<Uuid> {
    let capitaines = capitaines(r, season_team_id).await?;
    ensure!(
        capitaines.iter().all(|(_, d)| est_fictif(d)),
        "refus : un compte réel est capitaine de cette équipe, cette action revient au propriétaire"
    );
    capitaines.first().map(|(u, _)| *u).context("aucun capitaine dans cette équipe")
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

/// Matchs des saisons en cours et matchs visibles de pré-saison (publiés ou libres), une ligne par match.
pub async fn lister_matchs(r: &Recette) -> Result<Vec<String>> {
    let rows = sqlx::query!(
        r#"select m.id, s.name as saison, s.kind = 'tournament' as "tournoi!", d.rank, w.index, m.preseason_origin is not distinct from 'free' as "libre!", w.kind as "kind: WeekKind", w.map_mode as "map_mode: MapMode",
                  m.status as "status: MatchStatus", m.scheduled_at as "scheduled_at: Ts", ta.name as a, tb.name as b
           from matches m join divisions d on d.id = m.division_id join seasons s on s.id = d.season_id
           join weeks w on w.id = m.week_id
           join season_teams sa on sa.id = m.team_a_id join teams ta on ta.id = sa.team_id
           join season_teams sb on sb.id = m.team_b_id join teams tb on tb.id = sb.team_id
           where m.organization_id = $1 and match_visible(m)
             and (s.status = 'running' or (d.kind = 'preseason' and s.status = 'registration'))
           order by s.first_monday, d.rank, w.index, ta.name, m.created_at"#,
        r.org
    )
    .fetch_all(&r.db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|m| {
            let heure = m.scheduled_at.map(|t| t.to_jiff().to_string()).unwrap_or_default();
            let phase = match (m.kind, m.libre) {
                (WeekKind::Preseason, true) => "Pré-saison (libre)".into(),
                (WeekKind::Preseason, false) => "Pré-saison (proposé)".into(),
                _ if m.tournoi => format!("Tournoi/{:?}", m.map_mode),
                (kind, _) => format!("D{} {kind:?}/{:?}", m.rank, m.map_mode),
            };
            format!("{} {phase} S{}  {} vs {}  [{:?}] {heure}  {}", m.saison, m.index, m.a, m.b, m.status, m.id)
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
    let equipe = mine
        .iter()
        .find(|t| t.season_status == SeasonStatus::Running && t.season_kind == SeasonKind::Season)
        .context("aucune équipe en saison en cours")?;
    moves::request_leave(&r.db, equipe.season_team_id, user, user, now).await?;
    Ok(())
}

/// Équipe de la pré-saison en cours ou à venir la plus récente, par son nom.
async fn equipe_pre_saison(r: &Recette, nom: &str) -> Result<Uuid> {
    sqlx::query_scalar!(
        "select st.id from season_teams st join teams t on t.id = st.team_id join seasons s on s.id = st.season_id
         where st.organization_id = $1 and lower(t.name) = lower($2) and s.preseason_rounds is not null
           and s.status in ('registration', 'running')
         order by s.first_monday desc limit 1",
        r.org,
        nom.trim()
    )
    .fetch_optional(&r.db)
    .await?
    .ok_or_else(|| anyhow!("aucune équipe « {nom} » dans une saison avec pré-saison"))
}

/// L'équipe fictive défie une équipe pour un match libre de pré-saison. L'équipe du propriétaire peut être défiée : le bot
/// envoie alors un vrai message privé à ses capitaines.
pub async fn defier(r: &Recette, equipe: &str, adversaire: &str, now: Timestamp) -> Result<()> {
    let (a, b) = (equipe_pre_saison(r, equipe).await?, equipe_pre_saison(r, adversaire).await?);
    preseason_challenges::create_challenge(&r.db, a, b, capitaine_fictif(r, a).await?, now).await?;
    Ok(())
}

/// L'équipe fictive répond au défi reçu ; `adversaire` si elle en a plusieurs. Renvoie le match libre créé si elle accepte.
pub async fn repondre_defi(
    r: &Recette,
    equipe: &str,
    adversaire: Option<&str>,
    accepter: bool,
    now: Timestamp,
) -> Result<Option<Uuid>> {
    let st = equipe_pre_saison(r, equipe).await?;
    let user = capitaine_fictif(r, st).await?;
    let mut recus = preseason_challenges::team_challenges(&r.db, st, now).await?.context("aucune pré-saison en cours")?.pending;
    recus.retain(|c| !c.sent && adversaire.is_none_or(|a| a.trim().to_lowercase() == c.opponent.to_lowercase()));
    let defi = match recus.as_slice() {
        [d] => d.id,
        [] => bail!("aucun défi reçu en attente"),
        plusieurs => {
            let noms: Vec<&str> = plusieurs.iter().map(|d| d.opponent.as_str()).collect();
            bail!("plusieurs défis reçus, précisez --adversaire : {}", noms.join(", "))
        }
    };
    if !accepter {
        preseason_challenges::decline_challenge(&r.db, defi, user, now).await?;
        return Ok(None);
    }
    Ok(Some(preseason_challenges::accept_challenge(&r.db, defi, user, now).await?))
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
