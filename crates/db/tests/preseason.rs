//! Génération et régénération des rondes de pré-saison (#21).
mod common;

use std::collections::HashSet;

use common::Seed;
use splat_db::Error;
use splat_db::preseason::*;
use sqlx::PgPool;
use uuid::Uuid;

fn identity() -> GenerateOpts {
    GenerateOpts { shuffle: Some(Box::new(|v| v)) }
}

/// Saison en inscription avec une pré-saison de `rounds` rondes et `n` équipes de 4 joueurs (A, B, C…).
async fn setup(db: PgPool, n: usize, rounds: i32) -> (Seed, Uuid, Vec<Uuid>) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "registration", "2027-02-01").await;
    sqlx::query("update seasons set preseason_rounds = $2, preseason_first_monday = '2027-01-04' where id = $1")
        .bind(season)
        .bind(rounds)
        .execute(&s.db)
        .await
        .unwrap();
    let mut teams = vec![];
    for i in 0..n {
        teams.push(s.team_with_players(season, &format!("T{i}"), None, 4).await.0);
    }
    (s, season, teams)
}

async fn pairs(s: &Seed, season: Uuid, round: i32) -> Vec<(Uuid, Uuid)> {
    sqlx::query_as(
        "select m.team_a_id, m.team_b_id from matches m join weeks w on w.id = m.week_id join divisions d on d.id = w.division_id
         where d.season_id = $1 and d.kind = 'preseason' and w.index = $2 order by m.created_at, m.id",
    )
    .bind(season)
    .bind(round)
    .fetch_all(&s.db)
    .await
    .unwrap()
}

fn pair(a: Uuid, b: Uuid) -> (Uuid, Uuid) {
    (a.min(b), a.max(b))
}

fn set(p: &[(Uuid, Uuid)]) -> HashSet<(Uuid, Uuid)> {
    p.iter().map(|(a, b)| pair(*a, *b)).collect()
}

/// Valide tous les matchs de la ronde : l'équipe A gagne 4-0.
async fn validate_round(s: &Seed, season: Uuid, round: i32) {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "select m.id from matches m join weeks w on w.id = m.week_id join divisions d on d.id = w.division_id
         where d.season_id = $1 and d.kind = 'preseason' and w.index = $2",
    )
    .bind(season)
    .bind(round)
    .fetch_all(&s.db)
    .await
    .unwrap();
    for m in ids {
        validate(s, m).await;
    }
}

async fn validate(s: &Seed, m: Uuid) {
    for n in 1..=4 {
        s.game(m, n, "SZ", "scorch-gorge", "A").await;
    }
    sqlx::query("update matches set status = 'validated' where id = $1").bind(m).execute(&s.db).await.unwrap();
}

#[sqlx::test]
async fn creation_idempotente(db: PgPool) {
    let (s, season, _) = setup(db, 0, 3).await;
    let c = create_preseason(&s.db, season).await.unwrap();
    assert_eq!(c.weeks, 3);
    assert_eq!(create_preseason(&s.db, season).await.unwrap(), c);
    assert_eq!(s.count("select count(*) from weeks where kind = 'preseason'").await, 3);
    assert_eq!(s.count("select count(*) from divisions where kind = 'preseason' and rank = 0").await, 1);
    let starts: Vec<String> = sqlx::query_scalar("select starts_at::text from weeks where division_id = $1 order by index")
        .bind(c.division_id)
        .fetch_all(&s.db)
        .await
        .unwrap();
    assert_eq!(starts[0], "2027-01-03 23:00:00+00", "lundi 00:00 à Paris");
    assert_eq!(starts[1], "2027-01-10 23:00:00+00");

    let other = s.season("S2", "registration", "2027-06-07").await;
    assert!(matches!(create_preseason(&s.db, other).await, Err(Error::PreseasonNotEnabled)));
}

#[sqlx::test]
async fn creation_refusee_hors_brouillon(db: PgPool) {
    let (s, season, _) = setup(db, 0, 2).await;
    s.set_status(season, "running").await;
    assert!(matches!(create_preseason(&s.db, season).await, Err(Error::SeasonNotEditable(_))));
}

#[sqlx::test]
async fn ronde_1_seedee(db: PgPool) {
    let s = Seed::new(db).await;
    let prev = s.season("S0", "finished", "2026-01-05").await;
    let (d1, d2) = (s.division(prev, 1).await, s.division(prev, 2).await);
    let (w1, w2) = (s.week(d1, 1, "regular").await, s.week(d2, 1, "regular").await);
    let season = s.season("S1", "registration", "2027-02-01").await;
    sqlx::query("update seasons set preseason_rounds = 3, preseason_first_monday = '2027-01-04' where id = $1")
        .bind(season)
        .execute(&s.db)
        .await
        .unwrap();
    // A, B en D1 (A premier), C, D en D2 (C premier) ; E..H nouvelles.
    let mut now = std::collections::HashMap::new();
    let mut old = std::collections::HashMap::new();
    for (i, name) in ["A", "B", "C", "D"].into_iter().enumerate() {
        let team = s.team(name).await;
        let div = if i < 2 { d1 } else { d2 };
        old.insert(name, s.season_team(prev, team, Some(div)).await);
        let st = s.season_team(season, team, None).await;
        for k in 0..4 {
            let u = s.user(&format!("{name}{k}")).await;
            s.roster(season, st, u, k == 0).await;
        }
        now.insert(name, st);
    }
    s.played_match(d1, w1, old["A"], old["B"], "regular", "AAAA", None).await;
    s.played_match(d2, w2, old["C"], old["D"], "regular", "AAAA", None).await;
    for name in ["E", "F", "G", "H"] {
        now.insert(name, s.team_with_players(season, name, None, 4).await.0);
    }
    create_preseason(&s.db, season).await.unwrap();
    let r = generate_preseason_round(&s.db, season, 1, identity()).await.unwrap();
    assert_eq!((r.matches, r.bye), (4, None));
    // Ordre A B C D E F G H : haut contre bas, une D1 affronte une nouvelle équipe.
    let expected: HashSet<(Uuid, Uuid)> =
        [("A", "H"), ("B", "G"), ("C", "F"), ("D", "E")].into_iter().map(|(a, b)| pair(now[a], now[b])).collect();
    assert_eq!(set(&pairs(&s, season, 1).await), expected);
}

#[sqlx::test]
async fn effectif_impair_et_bye(db: PgPool) {
    let (s, season, teams) = setup(db, 5, 3).await;
    create_preseason(&s.db, season).await.unwrap();
    let r1 = generate_preseason_round(&s.db, season, 1, identity()).await.unwrap();
    assert_eq!((r1.matches, r1.bye), (2, Some(teams[4])));
    assert_eq!(s.count("select count(*) from preseason_byes").await, 1);
    let r2 = generate_preseason_round(&s.db, season, 2, identity()).await.unwrap();
    assert_eq!(r2.matches, 2);
    assert!(r2.bye.is_some() && r2.bye != Some(teams[4]), "un seul bye par équipe");
}

#[sqlx::test]
async fn roster_insuffisant(db: PgPool) {
    let (s, season, _) = setup(db, 4, 2).await;
    let (small, _) = s.team_with_players(season, "Petit", None, 3).await;
    create_preseason(&s.db, season).await.unwrap();
    let r = generate_preseason_round(&s.db, season, 1, identity()).await.unwrap();
    assert_eq!((r.matches, r.bye), (2, None));
    assert!(pairs(&s, season, 1).await.iter().all(|(a, b)| *a != small && *b != small));
}

#[sqlx::test]
async fn moins_de_deux_equipes(db: PgPool) {
    let (s, season, _) = setup(db, 1, 2).await;
    create_preseason(&s.db, season).await.unwrap();
    assert!(matches!(generate_preseason_round(&s.db, season, 1, identity()).await, Err(Error::NotEnoughTeams(1))));
}

#[sqlx::test]
async fn ronde_2_malgre_les_retards(db: PgPool) {
    let (s, season, _) = setup(db, 4, 2).await;
    create_preseason(&s.db, season).await.unwrap();
    generate_preseason_round(&s.db, season, 1, identity()).await.unwrap();
    let first: Uuid =
        sqlx::query_scalar("select id from matches where kind = 'preseason' order by id limit 1").fetch_one(&s.db).await.unwrap();
    validate(&s, first).await;
    generate_preseason_round(&s.db, season, 2, identity()).await.unwrap();
    let (r1, r2) = (set(&pairs(&s, season, 1).await), set(&pairs(&s, season, 2).await));
    assert_eq!((r1.len(), r2.len()), (2, 2));
    assert!(r1.is_disjoint(&r2), "aucune revanche");
}

#[sqlx::test]
async fn pas_de_revanche_sur_une_preseason_complete(db: PgPool) {
    let (s, season, _) = setup(db, 6, 3).await;
    create_preseason(&s.db, season).await.unwrap();
    let mut all = HashSet::new();
    for round in 1..=3 {
        generate_preseason_round(&s.db, season, round, GenerateOpts::default()).await.unwrap();
        validate_round(&s, season, round).await;
        for p in set(&pairs(&s, season, round).await) {
            assert!(all.insert(p), "paire rejouée à la ronde {round}");
        }
    }
    assert_eq!(all.len(), 9);
}

#[sqlx::test]
async fn ronde_existante_hors_bornes_ou_absente(db: PgPool) {
    let (s, season, _) = setup(db, 4, 2).await;
    assert!(matches!(generate_preseason_round(&s.db, season, 1, identity()).await, Err(Error::PreseasonMissing)));
    create_preseason(&s.db, season).await.unwrap();
    generate_preseason_round(&s.db, season, 1, identity()).await.unwrap();
    assert!(matches!(generate_preseason_round(&s.db, season, 1, identity()).await, Err(Error::PreseasonRoundExists)));
    assert!(matches!(generate_preseason_round(&s.db, season, 3, identity()).await, Err(Error::InvalidSetting(_))));
    assert!(matches!(generate_preseason_round(&s.db, season, 0, identity()).await, Err(Error::InvalidSetting(_))));
}

#[sqlx::test]
async fn regeneration(db: PgPool) {
    let (s, season, _) = setup(db, 4, 2).await;
    create_preseason(&s.db, season).await.unwrap();
    generate_preseason_round(&s.db, season, 1, identity()).await.unwrap();
    let old: Vec<Uuid> = sqlx::query_scalar("select id from matches").fetch_all(&s.db).await.unwrap();
    let r = regenerate_preseason_round(&s.db, season, 1, GenerateOpts::default()).await.unwrap();
    assert_eq!(r.matches, 2);
    let new: Vec<Uuid> = sqlx::query_scalar("select id from matches").fetch_all(&s.db).await.unwrap();
    assert_eq!(new.len(), 2);
    assert!(old.iter().all(|o| !new.contains(o)), "anciens matchs supprimés");

    sqlx::query("update matches set scheduled_at = '2027-01-06T20:00:00Z', status = 'scheduled' where id = $1")
        .bind(new[0])
        .execute(&s.db)
        .await
        .unwrap();
    assert!(matches!(regenerate_preseason_round(&s.db, season, 1, identity()).await, Err(Error::PreseasonRoundNotEmpty)));
    assert_eq!(s.count("select count(*) from matches").await, 2, "rien n'est supprimé");
}

#[sqlx::test]
async fn classement(db: PgPool) {
    let (s, season, teams) = setup(db, 5, 2).await;
    create_preseason(&s.db, season).await.unwrap();
    generate_preseason_round(&s.db, season, 1, identity()).await.unwrap();
    let first: Uuid = sqlx::query_scalar("select id from matches order by id limit 1").fetch_one(&s.db).await.unwrap();
    let rows = preseason_standings(&s.db, season).await.unwrap();
    let bye = rows.iter().find(|r| r.team_id == teams[4]).unwrap();
    assert_eq!((bye.wins, bye.played, bye.byes, bye.games_won), (1, 0, 1, 4));
    assert!(rows.iter().filter(|r| r.team_id != teams[4]).all(|r| r.played == 0), "non validé = neutre");
    validate(&s, first).await;
    let rows = preseason_standings(&s.db, season).await.unwrap();
    assert_eq!(rows.iter().filter(|r| r.played == 1).count(), 2);
}

#[sqlx::test]
async fn conteneur_hors_des_divisions_et_des_classements(db: PgPool) {
    let (s, season, _) = setup(db, 4, 1).await;
    let div = s.division(season, 1).await;
    let c = create_preseason(&s.db, season).await.unwrap();
    generate_preseason_round(&s.db, season, 1, identity()).await.unwrap();
    validate_round(&s, season, 1).await;
    let overview = splat_db::admin::season_admin_overview(&s.db, season).await.unwrap();
    assert_eq!(overview.divisions.len(), 1, "le conteneur n'est pas une division");
    assert_eq!(overview.divisions[0].division.id, div);
    // Les matchs de pré-saison validés ne sont jamais comptés dans un classement de division.
    let st = splat_db::standings::division_standings(&s.db, c.division_id).await.unwrap().unwrap();
    assert!(st.rows.is_empty());
}

#[sqlx::test]
async fn gardes_ronde_precedente_et_saison_terminee(db: PgPool) {
    let (s, season, _) = setup(db, 4, 3).await;
    create_preseason(&s.db, season).await.unwrap();
    assert!(matches!(generate_preseason_round(&s.db, season, 2, identity()).await, Err(Error::PreseasonPreviousRoundMissing)));
    generate_preseason_round(&s.db, season, 1, identity()).await.unwrap();
    generate_preseason_round(&s.db, season, 2, identity()).await.unwrap();
    s.set_status(season, "finished").await;
    assert!(matches!(generate_preseason_round(&s.db, season, 3, identity()).await, Err(Error::SeasonNotEditable(_))));
    assert!(matches!(regenerate_preseason_round(&s.db, season, 2, identity()).await, Err(Error::SeasonNotEditable(_))));
    assert_eq!(s.count("select count(*) from matches").await, 4, "rien n'est supprimé");
}
