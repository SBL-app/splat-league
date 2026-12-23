//! Tâches planifiées de la pré-saison (#27), lancées par le registre de production.
#[path = "../../db/tests/common/mod.rs"]
mod common;

use common::{Seed, at};
use splat_bot::jobs::{JobCtx, registry, run_tick};
use splat_db::preseason::{create_preseason, generate_week_draft, publish_week};
use splat_db::seeding::save_first_seeding;
use uuid::Uuid;

// Semaines de Paris (lundi 00:00) : semaine 1 du 2027-01-03T23:00Z au 2027-01-10T22:59:59.999Z, semaine 2 ensuite.
const SEMAINE_1: &str = "2027-01-03T23:00:00Z";
const AVANT_RONDE_2: &str = "2027-01-10T22:59:00Z";
const RONDE_2: &str = "2027-01-10T23:00:00Z";

/// Saison en inscription, pré-saison de 3 semaines configurée (conteneur pas créé), 4 équipes.
async fn setup(db: sqlx::PgPool) -> (Seed, Uuid) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "registration", "2027-02-01").await;
    sqlx::query("update seasons set preseason_rounds = 3, preseason_first_monday = '2027-01-04' where id = $1")
        .bind(season)
        .execute(&s.db)
        .await
        .unwrap();
    for i in 0..4 {
        s.team_with_players(season, &format!("T{i}"), None, 4).await;
    }
    (s, season)
}

async fn seed(s: &Seed, season: Uuid) {
    let teams: Vec<Uuid> =
        sqlx::query_scalar("select id from season_teams order by created_at, id").fetch_all(&s.db).await.unwrap();
    save_first_seeding(&s.db, season, &teams, &[2, 2], None).await.unwrap();
}

async fn tick(s: &Seed, now: &str) {
    let failed = run_tick(&registry(), &JobCtx { db: s.db.clone(), http: None, now: at(now) }).await;
    assert!(failed.is_empty(), "tâches en échec : {failed:?}");
}

async fn round_matches(s: &Seed, round: i32) -> Vec<(Uuid, String)> {
    sqlx::query_as(
        "select m.id, m.status::text from matches m join weeks w on w.id = m.week_id where w.kind = 'preseason' and w.index = $1
         order by m.id",
    )
    .bind(round)
    .fetch_all(&s.db)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn brouillon_du_lundi_genere_une_fois_et_staff_prevenu(db: sqlx::PgPool) {
    let (s, season) = setup(db).await;
    seed(&s, season).await;
    tick(&s, "2027-01-03T22:59:00Z").await;
    assert_eq!(s.count("select count(*) from weeks").await, 0, "semaine 1 pas commencée");

    // Lundi 00:00 : conteneur créé, brouillon invisible, un seul message au staff. Un redémarrage ne refait rien.
    tick(&s, SEMAINE_1).await;
    let w1 = round_matches(&s, 1).await;
    assert_eq!(w1.len(), 2);
    tick(&s, "2027-01-04T10:00:00Z").await;
    assert_eq!(round_matches(&s, 1).await, w1, "jamais refait");
    assert_eq!(s.count("select count(*) from weeks where published_at is not null").await, 0, "publié par l'admin seulement");
    let events = s.events().await;
    assert_eq!(events.len(), 1);
    assert_eq!(
        (events[0].0.as_str(), &events[0].1["week"], &events[0].1["matches"]),
        ("preseason.draft_ready", &1.into(), &2.into())
    );

    // Semaine 1 jamais publiée : la 2 vient quand même, et le brouillon passé ne devient pas « non joué ».
    tick(&s, RONDE_2).await;
    assert_eq!(round_matches(&s, 2).await.len(), 2);
    assert_eq!(round_matches(&s, 1).await, w1);
    assert_eq!(s.events().await.len(), 2);

    // Semaine 3 manquée en entier : pas de rattrapage.
    tick(&s, "2027-01-25T10:00:00Z").await;
    assert!(round_matches(&s, 3).await.is_empty());
}

/// Une donnée invalide : une alerte par cause, les autres saisons avancent, et le brouillon vient une fois corrigée.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn score_invalide_signale_une_fois_sans_bloquer_les_autres_saisons(db: sqlx::PgPool) {
    let (s, season) = setup(db).await;
    seed(&s, season).await;
    let container = create_preseason(&s.db, season).await.unwrap().division_id;
    let week: Uuid = sqlx::query_scalar("select id from weeks where index = 1").fetch_one(&s.db).await.unwrap();
    let t: Vec<Uuid> = sqlx::query_scalar("select id from season_teams order by preseason_seed").fetch_all(&s.db).await.unwrap();
    // Deux matchs libres validés avec deux manches seulement.
    let mut broken = vec![];
    for (a, b) in [(t[0], t[1]), (t[2], t[3])] {
        let m = s.played_match(container, week, a, b, "preseason", "AA", None).await;
        sqlx::query("update matches set preseason_origin = 'free' where id = $1").bind(m).execute(&s.db).await.unwrap();
        broken.push(m);
    }
    sqlx::query("update weeks set published_at = null").execute(&s.db).await.unwrap();
    let other = s.season("S2", "registration", "2027-02-01").await;
    sqlx::query("update seasons set preseason_rounds = 3, preseason_first_monday = '2027-01-04' where id = $1")
        .bind(other)
        .execute(&s.db)
        .await
        .unwrap();
    let (x, y) = (s.team_with_players(other, "X", None, 4).await.0, s.team_with_players(other, "Y", None, 4).await.0);
    save_first_seeding(&s.db, other, &[x, y], &[2], None).await.unwrap();

    let alerts = async || -> Vec<String> {
        let events = s.events().await.into_iter().filter(|e| e.1["retry"] == true);
        events.map(|e| e.1["warnings"][0].as_str().unwrap().to_string()).collect()
    };
    let proposed = "select count(*) from matches where preseason_origin = 'proposed'";
    for minute in ["2027-01-03T23:00:00Z", "2027-01-03T23:01:00Z", "2027-01-03T23:02:00Z"] {
        tick(&s, minute).await;
    }
    let first = alerts().await;
    assert_eq!(first.len(), 1, "{first:?}");
    assert!(first[0].starts_with(&format!("match {} terminé avec un score invalide", broken[0])), "{first:?}");
    assert_eq!(s.count(proposed).await, 1, "l'autre saison a son brouillon");

    // Cause suivante : nouvelle alerte. Tout corrigé : le brouillon vient seul.
    for (i, m) in broken.iter().enumerate() {
        for n in 3..=4 {
            s.game(*m, n, "SZ", "scorch-gorge", "A").await;
        }
        tick(&s, "2027-01-04T08:00:00Z").await;
        assert_eq!(alerts().await.len(), 2, "correction {i}");
    }
    assert_eq!(s.count(proposed).await, 3);
}

/// Base en panne pendant la génération : ni alerte, ni semaine marquée, et le tour suivant réussit.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn erreur_de_base_retentee_sans_alerte(db: sqlx::PgPool) {
    let (s, season) = setup(db).await;
    seed(&s, season).await;
    create_preseason(&s.db, season).await.unwrap();
    sqlx::query("alter table preseason_byes rename to panne").execute(&s.db).await.unwrap();
    let ctx = JobCtx { db: s.db.clone(), http: None, now: at(SEMAINE_1) };
    assert_eq!(run_tick(&registry(), &ctx).await, ["preseason-draft"]);
    assert!(s.events().await.is_empty());
    assert_eq!(s.count("select count(*) from weeks where drafted_at is not null").await, 0);
    sqlx::query("alter table panne rename to preseason_byes").execute(&s.db).await.unwrap();
    tick(&s, SEMAINE_1).await;
    assert_eq!(round_matches(&s, 1).await.len(), 2);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn sans_seeding_le_brouillon_reste_vide_et_le_staff_le_sait(db: sqlx::PgPool) {
    let (s, season) = setup(db).await;
    tick(&s, SEMAINE_1).await;
    tick(&s, "2027-01-04T10:00:00Z").await;
    let events = s.events().await;
    assert_eq!(events.len(), 1, "une seule alerte");
    assert_eq!(events[0].1["warnings"], serde_json::json!(["le premier seeding n'est pas enregistré"]));
    seed(&s, season).await;
    generate_week_draft(&s.db, season, 1, at("2027-01-04T11:00:00Z")).await.unwrap();
    assert_eq!(round_matches(&s, 1).await.len(), 2);
}

/// Minimum 2 sur 3 semaines : un match non joué puis un autre, une seule alerte par équipe malgré les tours suivants
/// (chaque tour repart de la base, comme après un redémarrage).
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn minimum_hors_d_atteinte_signale_une_fois_par_equipe(db: sqlx::PgPool) {
    let (s, season) = setup(db).await;
    seed(&s, season).await;
    create_preseason(&s.db, season).await.unwrap();
    s.preseason_maps().await;
    for (index, monday) in [(1, SEMAINE_1), (2, RONDE_2)] {
        tick(&s, monday).await;
        publish_week(&s.db, season, index, at(monday)).await.unwrap();
    }
    let warned = "select count(*) from bot_events where kind = 'preseason.minimum_unreachable'";
    tick(&s, "2027-01-17T22:59:00Z").await;
    assert_eq!(s.count(warned).await, 0, "la semaine 2 peut encore se jouer");
    for now in ["2027-01-17T23:00:00Z", "2027-01-17T23:01:00Z", "2027-01-25T10:00:00Z"] {
        tick(&s, now).await;
        assert_eq!(s.count(warned).await, 4, "{now}");
    }
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn match_non_joue_a_l_echeance_passe_non_joue_sans_sanction(db: sqlx::PgPool) {
    let (s, season) = setup(db).await;
    seed(&s, season).await;
    create_preseason(&s.db, season).await.unwrap();
    generate_week_draft(&s.db, season, 1, at(SEMAINE_1)).await.unwrap();
    s.preseason_maps().await;
    publish_week(&s.db, season, 1, at(SEMAINE_1)).await.unwrap();
    let r1 = round_matches(&s, 1).await;
    // Le second est planifié, le premier non.
    sqlx::query("update matches set status = 'scheduled', scheduled_at = '2027-01-08T19:00:00Z' where id = $1")
        .bind(r1[1].0)
        .execute(&s.db)
        .await
        .unwrap();
    let r1 = round_matches(&s, 1).await;
    tick(&s, AVANT_RONDE_2).await;
    assert_eq!(round_matches(&s, 1).await, r1, "semaine pas échue");

    // `ends_at` + 1 min, saison toujours en inscription ; deuxième passage sans effet.
    for _ in 0..2 {
        tick(&s, "2027-01-10T23:00:59.999Z").await;
        assert!(round_matches(&s, 1).await.iter().all(|(_, st)| st == "not_played"));
    }
    assert_eq!(s.count("select count(*) from matches where forfeit_loser is not null").await, 0);
    assert_eq!(s.count("select count(*) from postponements").await, 0);
    let events: Vec<_> = s.events().await.into_iter().filter(|e| e.0 != "preseason.draft_ready").collect();
    assert_eq!(events.len(), 1, "un seul message pour les deux matchs, malgré le second passage : {events:?}");
    assert_eq!((events[0].0.as_str(), reported(&events[0].1)), ("preseason.matches_not_played", ids(&r1)));
    assert_eq!(events[0].1["season_id"], season.to_string());
}

fn ids(matches: &[(Uuid, String)]) -> Vec<Uuid> {
    matches.iter().map(|m| m.0).collect()
}

/// Matchs signalés par un événement, triés comme `round_matches`.
fn reported(payload: &serde_json::Value) -> Vec<Uuid> {
    let mut ids: Vec<Uuid> = serde_json::from_value(payload["match_ids"].clone()).unwrap();
    ids.sort();
    ids
}

/// Semaine 1 toute jouée, semaine 2 en partie, brouillon de la 3 jamais publié, un match libre de la semaine 1 : rien en
/// semaine 1, un message en semaine 2, le match libre seul à la fin de la pré-saison.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn matchs_non_joues_signales_une_fois_par_echeance(db: sqlx::PgPool) {
    let (s, season) = setup(db).await;
    seed(&s, season).await;
    let container = create_preseason(&s.db, season).await.unwrap().division_id;
    s.preseason_maps().await;
    let signals = async || -> Vec<Vec<Uuid>> {
        let events = s.events().await.into_iter().filter(|e| e.0 == "preseason.matches_not_played");
        events.map(|e| reported(&e.1)).collect()
    };
    let validate = async |id: Uuid| {
        for n in 1..=4 {
            s.game(id, n, "SZ", "scorch-gorge", "A").await;
        }
        sqlx::query("update matches set status = 'validated' where id = $1").bind(id).execute(&s.db).await.unwrap();
    };

    tick(&s, SEMAINE_1).await;
    publish_week(&s.db, season, 1, at(SEMAINE_1)).await.unwrap();
    let w1 = round_matches(&s, 1).await;
    for (id, _) in &w1 {
        validate(*id).await;
    }
    let free: Uuid = sqlx::query_scalar(
        "insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id, kind, preseason_origin)
         select organization_id, division_id, week_id, week_id, team_b_id, team_a_id, 'preseason', 'free' from matches
         where id = $1 and division_id = $2 returning id",
    )
    .bind(w1[0].0)
    .bind(container)
    .fetch_one(&s.db)
    .await
    .unwrap();

    tick(&s, RONDE_2).await;
    assert!(signals().await.is_empty(), "semaine 1 toute jouée, match libre encore jouable");
    publish_week(&s.db, season, 2, at(RONDE_2)).await.unwrap();
    let w2 = round_matches(&s, 2).await;
    validate(w2[0].0).await;

    for now in ["2027-01-17T23:00:00Z", "2027-01-17T23:01:00Z"] {
        tick(&s, now).await;
        assert_eq!(signals().await, [vec![w2[1].0]], "{now}");
    }
    let w3 = round_matches(&s, 3).await;
    assert_eq!(w3.len(), 2, "brouillon de la semaine 3");
    for now in ["2027-01-24T23:00:00Z", "2027-01-24T23:01:00Z"] {
        tick(&s, now).await;
        assert_eq!(signals().await, [vec![w2[1].0], vec![free]], "{now} : brouillon jamais signalé");
    }
    assert_eq!(round_matches(&s, 3).await, w3);
}
