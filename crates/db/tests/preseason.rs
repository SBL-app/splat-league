//! Conteneur, brouillons, échanges et publication des semaines de pré-saison (#223).
mod common;

use std::collections::HashSet;

use common::{Seed, at};
use splat_core::Mode;
use splat_db::bot_events::Origin;
use splat_db::preseason::*;
use splat_db::preseason_weeks::{PreseasonWeekState, PreseasonWeekView, preseason_weeks};
use splat_db::seeding::{first_seeding, insert_late_team, save_first_seeding};
use splat_db::slots::{propose_slot, staff_set_schedule};
use splat_db::week_config::{WeekConfig, WeekPool, set_season_week_config};
use splat_db::{DivisionKind, Error, MatchIntent};
use sqlx::PgPool;
use uuid::Uuid;

/// Dans la semaine 1 (Paris) : du 2027-01-03T23:00Z au 2027-01-10T22:59:59.999Z.
const S1: &str = "2027-01-05T12:00:00Z";

/// Saison en inscription avec une pré-saison de `rounds` semaines et `n` équipes de 4 joueurs (A, B, C…).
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

/// Valide tous les matchs de la semaine : l'équipe A gagne 4-0.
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

/// Comme [`setup`], conteneur créé et premier seeding enregistré dans l'ordre d'inscription.
async fn seeded(db: PgPool, sizes: &[usize], weeks: i32) -> (Seed, Uuid, Vec<Uuid>) {
    let (s, season, teams) = setup(db, sizes.iter().sum(), weeks).await;
    create_preseason(&s.db, season).await.unwrap();
    save_first_seeding(&s.db, season, &teams, sizes, None).await.unwrap();
    s.preseason_maps().await;
    (s, season, teams)
}

async fn draft(s: &Seed, season: Uuid, week: i32) -> WeekDraft {
    generate_week_draft(&s.db, season, week, at(S1)).await.unwrap()
}

async fn rest_of(s: &Seed, week: i32) -> Option<Uuid> {
    sqlx::query_scalar("select b.season_team_id from preseason_byes b join weeks w on w.id = b.week_id where w.index = $1")
        .bind(week)
        .fetch_optional(&s.db)
        .await
        .unwrap()
}

async fn free_match(s: &Seed, week: i32, a: Uuid, b: Uuid) -> Uuid {
    sqlx::query_scalar(
        "insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id, kind, preseason_origin)
         select organization_id, division_id, id, id, $2, $3, 'preseason', 'free' from weeks where kind = 'preseason' and index = $1
         returning id",
    )
    .bind(week)
    .bind(a)
    .bind(b)
    .fetch_one(&s.db)
    .await
    .unwrap()
}

#[sqlx::test]
async fn brouillon_origine_intention_et_repos(db: PgPool) {
    let (s, season, t) = seeded(db, &[2, 3], 3).await;
    let d = draft(&s, season, 1).await;
    let rest = t.iter().min().copied();
    assert_eq!((d.matches, d.rest, d.warnings.len()), (2, rest, 0), "repos par identifiant, pas par classement");
    let rows: Vec<(Uuid, Uuid, String, MatchIntent)> =
        sqlx::query_as("select team_a_id, team_b_id, preseason_origin::text, preseason_intent from matches")
            .fetch_all(&s.db)
            .await
            .unwrap();
    let division = |id: Uuid| usize::from(t.iter().position(|x| *x == id).unwrap() >= 2);
    for (a, b, origin, intent) in rows {
        let expected = if division(a) == division(b) { MatchIntent::ConfirmLevel } else { MatchIntent::TestLimit };
        assert_eq!((origin.as_str(), intent), ("proposed", expected));
    }
    assert_eq!(s.count("select count(*) from weeks where drafted_at is not null and published_at is null").await, 1);
    assert_eq!(rest_of(&s, 1).await, rest);

    // Refait : remplace les matchs proposés, garde les libres de la semaine.
    free_match(&s, 1, t[0], t[4]).await;
    draft(&s, season, 1).await;
    assert_eq!(s.count("select count(*) from matches where preseason_origin = 'proposed'").await, 2);
    assert_eq!(s.count("select count(*) from matches where preseason_origin = 'free'").await, 1);
    assert_eq!(s.count("select count(*) from preseason_byes").await, 1);
}

#[sqlx::test]
async fn sans_revanche_et_second_repos_une_fois_le_tour_fini(db: PgPool) {
    let (s, season, _) = seeded(db, &[3], 3).await;
    let (mut met, mut rested) = (HashSet::new(), HashSet::new());
    for week in 1..=3 {
        draft(&s, season, week).await;
        assert!(publish_week(&s.db, season, week, at(S1)).await.unwrap());
        validate_round(&s, season, week).await;
        assert!(set(&pairs(&s, season, week).await).into_iter().all(|p| met.insert(p)), "revanche en semaine {week}");
        assert!(rested.insert(rest_of(&s, week).await.unwrap()), "second repos avant la fin du tour");
    }
    // Un second repos est désormais permis par le schéma (migration 0019).
    let again = "insert into preseason_byes (organization_id, week_id, season_team_id)
                 select b.organization_id, w.id, b.season_team_id from preseason_byes b join weeks w on w.index = 2
                 join weeks w1 on w1.id = b.week_id and w1.index = 1";
    sqlx::query(again).execute(&s.db).await.unwrap();
}

#[sqlx::test]
async fn equipes_ecartees_signalees(db: PgPool) {
    let (s, season, t) = seeded(db, &[2, 2], 2).await;
    sqlx::query("update roster_entries set left_at = now() where season_team_id = $1 and is_captain")
        .bind(t[1])
        .execute(&s.db)
        .await
        .unwrap();
    s.team_with_players(season, "Tardive", None, 4).await;
    let d = draft(&s, season, 1).await;
    assert_eq!((d.matches, d.rest), (1, [t[0], t[2], t[3]].into_iter().min()));
    assert_eq!(d.warnings, ["sans match, moins de 4 joueurs : T1", "sans match, absente(s) du premier seeding : Tardive"]);
    // Prévenu aussi quand c'est l'admin qui génère, parce qu'il y a des avertissements.
    let events = s.events().await;
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].1["warnings"].as_array().unwrap().len(), 2);
}

#[sqlx::test]
async fn division_entiere_non_prete(db: PgPool) {
    // La première, celle du milieu ou la dernière : taille ramenée à 0, le reste joue quand même.
    let (s, season, t) = seeded(db, &[2, 2, 2], 1).await;
    for absent in [0..2, 2..4, 4..6] {
        let teams = &t[absent.clone()];
        let set_left = "update roster_entries set left_at = case when $2 then now() end where season_team_id = any($1)";
        sqlx::query(set_left).bind(teams).bind(true).execute(&s.db).await.unwrap();
        let d = draft(&s, season, 1).await;
        assert_eq!((d.matches, d.rest, d.warnings.len()), (2, None, 1), "{absent:?} : {:?}", d.warnings);
        assert!(pairs(&s, season, 1).await.iter().all(|(a, b)| !teams.contains(a) && !teams.contains(b)));
        sqlx::query(set_left).bind(teams).bind(false).execute(&s.db).await.unwrap();
    }
}

#[sqlx::test]
async fn trop_de_matchs_libres_puis_plus_aucun_appariement(db: PgPool) {
    let (s, season, t) = seeded(db, &[2], 2).await;
    let free = free_match(&s, 1, t[1], t[0]).await;
    let d = draft(&s, season, 1).await;
    assert_eq!((d.matches, d.warnings.as_slice()), (1, ["revanche d'un match libre : T0 – T1".to_string()].as_slice()));
    // Non joué : ce n'est plus une rencontre.
    sqlx::query("update matches set status = 'not_played' where id = $1").bind(free).execute(&s.db).await.unwrap();
    assert!(draft(&s, season, 1).await.warnings.is_empty());

    // Semaine 2 : la seule rencontre possible est déjà proposée.
    let err = generate_week_draft(&s.db, season, 2, at(S1)).await;
    assert!(matches!(err, Err(Error::PreseasonProposal(_))));
    let d = generate_due_draft(&s.db, season, 2, at(S1)).await.unwrap().unwrap();
    assert_eq!(
        (d.matches, d.warnings.as_slice()),
        (0, ["matchs de pré-saison impossibles à proposer : aucun appariement sans revanche".to_string()].as_slice())
    );
    assert!(generate_due_draft(&s.db, season, 2, at(S1)).await.unwrap().is_none(), "jamais refait par la tâche");
    assert!(matches!(publish_week(&s.db, season, 2, at(S1)).await, Err(Error::PreseasonDraftEmpty)));
}

#[sqlx::test]
async fn gardes_du_brouillon(db: PgPool) {
    let (s, season, t) = setup(db, 4, 2).await;
    let generate = async |week, now| generate_week_draft(&s.db, season, week, at(now)).await;
    assert!(matches!(generate(1, S1).await, Err(Error::PreseasonMissing)));
    create_preseason(&s.db, season).await.unwrap();
    assert!(matches!(generate(1, S1).await, Err(Error::PreseasonSeedingMissing)));
    save_first_seeding(&s.db, season, &t, &[4], None).await.unwrap();
    assert!(matches!(generate(3, S1).await, Err(Error::PreseasonMissing)));
    assert!(matches!(generate(1, "2027-01-10T23:00:00Z").await, Err(Error::PreseasonWeekOver)));
    generate(1, S1).await.unwrap();
    // Cartes exigées, imposées seulement.
    assert!(matches!(publish_week(&s.db, season, 1, at(S1)).await, Err(Error::PreseasonMapsMissing)));
    let pickban = WeekConfig::Pickban {
        game0_stage: "scorch-gorge".into(),
        bans_per_turn: 1,
        games: (1..=7).map(|n| (n, Mode::SZ)).collect(),
        pools: vec![WeekPool { mode: Mode::SZ, stages: None }],
    };
    let set = async |c: &WeekConfig| set_season_week_config(&s.db, season, DivisionKind::Preseason, 1, c).await;
    assert!(matches!(set(&pickban).await, Err(Error::PreseasonPickban)));
    let games = (1..=7).map(|n| (n, Mode::SZ, "scorch-gorge".to_string())).collect();
    assert_eq!(set(&WeekConfig::Imposed { games }).await.unwrap(), 1);
    publish_week(&s.db, season, 1, at(S1)).await.unwrap();
    assert!(matches!(generate(1, S1).await, Err(Error::PreseasonWeekPublished)));
    s.set_status(season, "finished").await;
    assert!(matches!(generate(2, S1).await, Err(Error::SeasonNotEditable(_))));
}

#[sqlx::test]
async fn echange(db: PgPool) {
    let (s, season, t) = seeded(db, &[2, 3], 2).await;
    draft(&s, season, 1).await;
    let before = pairs(&s, season, 1).await;
    let rest = rest_of(&s, 1).await.unwrap();
    let ((a, b), (c, d)) = (before[0], before[1]);
    let swap = async |x, y| swap_teams(&s.db, season, 1, x, y, at(S1)).await;

    assert!(matches!(swap(a, b).await, Err(Error::PreseasonSwap(_))), "déjà dans le même match");
    assert!(matches!(swap(a, a).await, Err(Error::PreseasonSwap(_))));
    // Équipe sans place cette semaine : elle ne peut pas entrer dans un second match.
    let late = s.team_with_players(season, "Tardive", None, 4).await.0;
    assert!(matches!(swap(a, late).await, Err(Error::PreseasonSwap(_))));

    swap(b, d).await.unwrap();
    let after = pairs(&s, season, 1).await;
    assert_eq!(set(&after), HashSet::from([pair(a, d), pair(c, b)]));
    // Repos contre match, et chaque équipe figure toujours une seule fois.
    swap(a, rest).await.unwrap();
    assert_eq!(rest_of(&s, 1).await, Some(a));
    let after = pairs(&s, season, 1).await;
    assert_eq!(set(&after), HashSet::from([pair(rest, d), pair(c, b)]));
    let all: HashSet<Uuid> = after.iter().flat_map(|p| [p.0, p.1]).chain([a]).collect();
    assert_eq!(all, t.iter().copied().collect());
    let wrong =
        "select count(*) from matches m join season_teams a on a.id = m.team_a_id join season_teams b on b.id = m.team_b_id
                 where a.id > b.id
                    or (m.preseason_intent = 'confirm_level') <> ((a.preseason_seed <= 2) = (b.preseason_seed <= 2))";
    assert_eq!(s.count(wrong).await, 0, "ordre A/B sans rapport avec le classement, intention recalculée");

    // Revanche d'un match libre (même semaine) : refusée, rien ne change.
    free_match(&s, 1, b, d).await;
    assert!(matches!(swap(c, d).await, Err(Error::PreseasonSwap(_))));
    // Revanche d'un match proposé d'une autre semaine.
    sqlx::query("delete from matches where preseason_origin = 'free'").execute(&s.db).await.unwrap();
    draft(&s, season, 2).await;
    let week2 = set(&pairs(&s, season, 2).await);
    let week1 = pairs(&s, season, 1).await;
    let (p, q) = (week1[0], week1[1]);
    for (x, y) in [(p.1, q.1), (p.1, q.0)] {
        let other = if y == q.1 { q.0 } else { q.1 };
        let rematch = week2.contains(&pair(p.0, y)) || week2.contains(&pair(other, x));
        assert_eq!(swap(x, y).await.is_err(), rematch);
        if !rematch {
            swap(x, y).await.unwrap();
        }
    }
    assert_eq!(set(&pairs(&s, season, 1).await), set(&week1));
}

#[sqlx::test]
async fn revanche_d_une_autre_semaine_refusee_a_l_echange(db: PgPool) {
    let (s, season, _) = seeded(db, &[4], 2).await;
    draft(&s, season, 1).await;
    let w1 = pairs(&s, season, 1).await;
    draft(&s, season, 2).await;
    let w2 = pairs(&s, season, 2).await;
    // L'adversaire de la semaine 1 de w2[0].0 est dans l'autre match de la semaine 2 : l'échange recrée la rencontre.
    let old = w1.iter().find_map(|p| if p.0 == w2[0].0 { Some(p.1) } else { (p.1 == w2[0].0).then_some(p.0) }).unwrap();
    assert!(matches!(swap_teams(&s.db, season, 2, w2[0].1, old, at(S1)).await, Err(Error::PreseasonSwap(_))));
    assert_eq!(pairs(&s, season, 2).await, w2, "rien ne change");
}

#[sqlx::test]
async fn deux_publications_simultanees(db: PgPool) {
    let (s, season, t) = seeded(db, &[2, 2], 2).await;
    draft(&s, season, 1).await;
    let (a, b) = tokio::join!(publish_week(&s.db, season, 1, at(S1)), publish_week(&s.db, season, 1, at(S1)));
    assert_eq!(a.unwrap() as u8 + b.unwrap() as u8, 1);
    assert_eq!(s.count("select count(*) from matches").await, 2);

    // Le seeding est figé par la première publication, pas par les suivantes.
    let frozen = first_seeding(&s.db, season).await.unwrap().frozen_at.unwrap();
    assert_eq!(frozen.to_jiff(), at(S1));
    assert!(matches!(save_first_seeding(&s.db, season, &t, &[4], None).await, Err(Error::PreseasonSeedingFrozen)));
    draft(&s, season, 2).await;
    publish_week(&s.db, season, 2, at("2027-01-12T12:00:00Z")).await.unwrap();
    assert_eq!(first_seeding(&s.db, season).await.unwrap().frozen_at.unwrap().to_jiff(), at(S1));
}

#[sqlx::test]
async fn premier_seeding(db: PgPool) {
    let s = Seed::new(db).await;
    let prev = s.season("S0", "finished", "2026-01-05").await;
    let (d1, d2) = (s.division(prev, 1).await, s.division(prev, 2).await);
    let (w1, w2) = (s.week(d1, 1, "regular").await, s.week(d2, 1, "regular").await);
    let season = s.season("S1", "registration", "2027-02-01").await;
    let (mut old, mut now) = (vec![], vec![]);
    // A bat B en D1, D bat C en D2.
    for (name, div) in [("A", d1), ("B", d1), ("C", d2), ("D", d2)] {
        let team = s.team(name).await;
        old.push(s.season_team(prev, team, Some(div)).await);
        now.push(s.season_team(season, team, None).await);
    }
    s.played_match(d1, w1, old[0], old[1], "regular", "AAAA", None).await;
    s.played_match(d2, w2, old[2], old[3], "regular", "BBBB", None).await;
    let new = s.team_with_players(season, "Nouvelle", None, 4).await.0;

    let f = first_seeding(&s.db, season).await.unwrap();
    let ids = |v: &[splat_db::seeding::SeedingTeam]| v.iter().map(|t| t.season_team_id).collect::<Vec<_>>();
    assert_eq!((ids(&f.order), ids(&f.to_place)), (vec![now[0], now[1], now[3], now[2]], vec![new]));
    assert_eq!((f.division_sizes, f.saved, f.frozen_at.is_none()), (vec![2, 2], false, true));

    let save = async |order: &[Uuid], sizes: &[usize]| save_first_seeding(&s.db, season, order, sizes, None).await;
    assert!(matches!(save(&now, &[4]).await, Err(Error::PreseasonNotEnabled)));
    let config = PreseasonConfig { rounds: 2, first_monday: "2027-01-04".into(), required: false, min_matches: None };
    set_preseason_config(&s.db, season, Some(&config), false, at(S1)).await.unwrap();
    for (order, sizes) in [(&now[..], &[3][..]), (&now[..], &[4, 0]), (&[now[0], now[0]], &[2]), (&[], &[])] {
        assert!(matches!(save(order, sizes).await, Err(Error::InvalidSetting(_))), "{sizes:?}");
    }
    assert!(matches!(save(&[old[0]], &[1]).await, Err(Error::UnknownSeasonTeam(_))));
    assert!(matches!(insert_late_team(&s.db, season, new, 1, 1, None).await, Err(Error::PreseasonSeedingMissing)));

    save(&now, &[1, 3]).await.unwrap();
    let reversed: Vec<Uuid> = now.iter().rev().copied().collect();
    save(&reversed, &[1, 3]).await.unwrap();
    // Dernière place de D1, au ras de la limite : l'effectif de D1 augmente, pas celui de D2.
    insert_late_team(&s.db, season, new, 1, 2, None).await.unwrap();
    let f = first_seeding(&s.db, season).await.unwrap();
    assert_eq!(ids(&f.order), [now[3], new, now[2], now[1], now[0]]);
    assert_eq!((f.division_sizes, f.saved, f.to_place.len()), (vec![2, 3], true, 0));
    assert!(matches!(insert_late_team(&s.db, season, new, 1, 1, None).await, Err(Error::InvalidSetting(_))), "déjà placée");
    let late = s.team_with_players(season, "Tardive", None, 4).await.0;
    for (division, position) in [(0, 1), (3, 1), (1, 0), (1, 4)] {
        assert!(matches!(insert_late_team(&s.db, season, late, division, position, None).await, Err(Error::InvalidSetting(_))));
    }

    // Désactiver la pré-saison efface le seeding ; changer sa durée, non.
    set_preseason_config(&s.db, season, Some(&PreseasonConfig { rounds: 3, ..config }), false, at(S1)).await.unwrap();
    assert!(first_seeding(&s.db, season).await.unwrap().saved);
    set_preseason_config(&s.db, season, None, false, at(S1)).await.unwrap();
    assert!(!first_seeding(&s.db, season).await.unwrap().saved);
    assert_eq!(s.count("select count(*) from season_teams where preseason_seed is not null").await, 0);
}

#[sqlx::test]
async fn equipe_tardive_joue_la_semaine_suivante_sans_etre_au_repos(db: PgPool) {
    let (s, season, _) = seeded(db, &[2, 3], 3).await;
    draft(&s, season, 1).await;
    publish_week(&s.db, season, 1, at(S1)).await.unwrap();
    let mut late = vec![];
    for name in ["Tardive 1", "Tardive 2"] {
        let t = s.team_with_players(season, name, None, 4).await.0;
        // Dernière : sans crédit de repos, elle serait la candidate naturelle.
        let size = first_seeding(&s.db, season).await.unwrap().division_sizes[1];
        insert_late_team(&s.db, season, t, 2, size + 1, None).await.unwrap();
        late.push(t);
    }
    let d = draft(&s, season, 2).await;
    assert_eq!(d.matches, 3);
    assert!(d.rest.is_some_and(|r| !late.contains(&r)), "les équipes tardives jouent");
}

/// La place d'une équipe insérée après le gel se corrige jusqu'à son premier match visible ; les autres ne bougent plus.
#[sqlx::test]
async fn place_d_une_equipe_tardive_modifiable_jusqu_a_son_premier_match(db: PgPool) {
    let (s, season, t) = seeded(db, &[2, 3], 3).await;
    let waiting = s.team_with_players(season, "Inscrite avant le gel", None, 4).await.0;
    draft(&s, season, 1).await;
    publish_week(&s.db, season, 1, at(S1)).await.unwrap();
    let late = s.team_with_players(season, "Tardive", None, 4).await.0;
    let place = async |team: Uuid, d: usize, p: usize| insert_late_team(&s.db, season, team, d, p, None).await;
    let seeding = async || {
        let f = first_seeding(&s.db, season).await.unwrap();
        let movable: Vec<Uuid> = f.order.iter().filter(|t| t.movable()).map(|t| t.season_team_id).collect();
        (f.order.iter().map(|t| t.season_team_id).collect::<Vec<_>>(), f.division_sizes, movable)
    };
    let fixed = async |team: Uuid| matches!(place(team, 1, 1).await, Err(Error::InvalidSetting(_)));

    place(late, 1, 1).await.unwrap();
    assert_eq!(seeding().await, (vec![late, t[0], t[1], t[2], t[3], t[4]], vec![3, 3], vec![late]));
    // Vers la division du dessous, dans la même, puis retour. La place se compte sans l'équipe déplacée.
    place(late, 2, 4).await.unwrap();
    assert_eq!(seeding().await, (vec![t[0], t[1], t[2], t[3], t[4], late], vec![2, 4], vec![late]));
    place(late, 2, 1).await.unwrap();
    assert_eq!(seeding().await, (vec![t[0], t[1], late, t[2], t[3], t[4]], vec![2, 4], vec![late]));
    assert!(matches!(place(late, 2, 5).await, Err(Error::InvalidSetting(_))), "place inexistante");
    place(late, 1, 3).await.unwrap();
    assert_eq!(seeding().await, (vec![t[0], t[1], late, t[2], t[3], t[4]], vec![3, 3], vec![late]));
    place(waiting, 2, 1).await.unwrap();
    assert_eq!(seeding().await.2, [late, waiting], "inscrite avant le gel, insérée après");

    // Seeding initial : jamais, même l'équipe au repos, sans match publié.
    for team in &t {
        assert!(fixed(*team).await);
    }
    // Un match libre compte ; un brouillon, non, jusqu'à sa publication.
    free_match(&s, 1, waiting, t[0]).await;
    assert!(fixed(waiting).await);
    let d = draft(&s, season, 2).await;
    assert!(d.rest != Some(late));
    place(late, 1, 1).await.unwrap();
    publish_week(&s.db, season, 2, at(S1)).await.unwrap();
    assert!(fixed(late).await);
    assert_eq!(seeding().await, (vec![late, t[0], t[1], waiting, t[2], t[3], t[4]], vec![3, 4], vec![]));
}

/// Semaine sans brouillon où un match libre existe déjà.
async fn week_with_free_match(db: PgPool) -> (Seed, Uuid, Vec<Uuid>, Uuid) {
    let (s, season, t) = seeded(db, &[2, 3], 2).await;
    let free = free_match(&s, 1, t[0], t[4]).await;
    (s, season, t, free)
}

async fn free_ids(s: &Seed) -> Vec<Uuid> {
    sqlx::query_scalar("select id from matches where preseason_origin = 'free'").fetch_all(&s.db).await.unwrap()
}

#[sqlx::test]
async fn match_libre_seul_la_semaine_reste_a_generer(db: PgPool) {
    let (s, season, _, free) = week_with_free_match(db).await;
    assert_eq!(due_week_drafts(&s.db, at(S1)).await.unwrap(), [(season, 1)]);
    assert_eq!(view(&s, season, 1, S1).await.state, PreseasonWeekState::Upcoming);
    assert!(matches!(publish_week(&s.db, season, 1, at(S1)).await, Err(Error::PreseasonDraftEmpty)), "rien de proposé");

    let d = generate_due_draft(&s.db, season, 1, at(S1)).await.unwrap().unwrap();
    assert_eq!(d.matches, 2);
    assert_eq!(view(&s, season, 1, S1).await.state, PreseasonWeekState::Draft);
    assert!(due_week_drafts(&s.db, at(S1)).await.unwrap().is_empty());
    assert_eq!(free_ids(&s).await, [free]);
}

#[sqlx::test]
async fn match_libre_garde_quand_le_brouillon_est_refait_echange_ou_publie(db: PgPool) {
    let (s, season, _, free) = week_with_free_match(db).await;
    draft(&s, season, 1).await;
    draft(&s, season, 1).await;
    assert_eq!(free_ids(&s).await, [free], "brouillon refait");
    let (a, b): (Uuid, Uuid) =
        sqlx::query_as("select team_a_id, team_b_id from matches where id = $1").bind(free).fetch_one(&s.db).await.unwrap();
    let p = pairs(&s, season, 1).await.into_iter().filter(|x| *x != (a, b)).collect::<Vec<_>>();
    // Selon le tirage, l'échange passe ou crée une revanche : le match libre ne bouge dans aucun cas.
    let _ = swap_teams(&s.db, season, 1, p[0].1, p[1].1, at(S1)).await;
    let same = sqlx::query_as::<_, (Uuid, Uuid)>("select team_a_id, team_b_id from matches where id = $1").bind(free);
    assert_eq!(same.fetch_one(&s.db).await.unwrap(), (a, b), "échange");
    publish_week(&s.db, season, 1, at(S1)).await.unwrap();
    assert_eq!(free_ids(&s).await, [free], "publication");
}

#[sqlx::test]
async fn match_libre_garde_quand_la_configuration_change(db: PgPool) {
    let (s, season, _, free) = week_with_free_match(db).await;
    // Premier lundi figé, désactivation refusée ; la durée, elle, change (voir plus bas).
    let config = PreseasonConfig { rounds: 2, first_monday: "2027-01-11".into(), required: false, min_matches: None };
    for c in [Some(&config), None] {
        assert!(matches!(set_preseason_config(&s.db, season, c, false, at(S1)).await, Err(Error::InvalidSetting(_))));
    }
    let container = create_preseason(&s.db, season).await.unwrap().division_id;
    let clear = splat_db::admin::clear_division_schedule(&s.db, container).await;
    assert!(matches!(clear, Err(Error::DivisionNotFound)), "le conteneur ne s'efface pas comme un calendrier");
    assert_eq!(free_ids(&s).await, [free]);
}

#[sqlx::test]
async fn conteneur_hors_des_divisions_et_des_classements(db: PgPool) {
    let (s, season, _) = seeded(db, &[4], 1).await;
    let div = s.division(season, 1).await;
    draft(&s, season, 1).await;
    publish_week(&s.db, season, 1, at(S1)).await.unwrap();
    validate_round(&s, season, 1).await;
    let overview = splat_db::admin::season_admin_overview(&s.db, season).await.unwrap();
    assert_eq!(overview.divisions.len(), 1, "le conteneur n'est pas une division");
    assert_eq!(overview.divisions[0].division.id, div);
    // Les matchs de pré-saison validés ne sont jamais comptés dans un classement de division.
    let container = create_preseason(&s.db, season).await.unwrap().division_id;
    let st = splat_db::standings::division_standings(&s.db, container).await.unwrap().unwrap();
    assert!(st.rows.is_empty());
}

async fn view(s: &Seed, season: Uuid, week: usize, now: &str) -> PreseasonWeekView {
    preseason_weeks(&s.db, season, at(now)).await.unwrap().remove(week - 1)
}

async fn captain(s: &Seed, team: Uuid) -> Uuid {
    sqlx::query_scalar("select user_id from roster_entries where season_team_id = $1 and is_captain")
        .bind(team)
        .fetch_one(&s.db)
        .await
        .unwrap()
}

#[sqlx::test]
async fn vue_du_brouillon_et_avertissements_recalcules(db: PgPool) {
    let (s, season, t) = seeded(db, &[2, 2, 2], 2).await;
    assert_eq!(view(&s, season, 1, S1).await.state, PreseasonWeekState::Upcoming);
    draft(&s, season, 1).await;
    let w = view(&s, season, 1, S1).await;
    assert_eq!((w.state, w.matches.len(), w.maps_ready, w.warnings.len()), (PreseasonWeekState::Draft, 3, true, 0));
    assert_eq!(w.swappable().len(), 6);
    // Rapproche la première et la dernière : écart élargi, visible sans refaire le brouillon.
    let m = w.matches.iter().find(|m| m.team_a_id == t[0] || m.team_b_id == t[0]).unwrap();
    let opponent = if m.team_a_id == t[0] { m.team_b_id } else { m.team_a_id };
    swap_teams(&s.db, season, 1, opponent, t[5], at(S1)).await.unwrap();
    let free = free_match(&s, 1, t[5], t[0]).await;
    s.team_with_players(season, "Tardive", None, 4).await;
    let w = view(&s, season, 1, S1).await;
    let teams = if t[0] < t[5] { "T0 – T5" } else { "T5 – T0" };
    assert_eq!(
        w.warnings,
        [
            "sans match, absente(s) du premier seeding : Tardive".to_string(),
            format!("écart de division élargi : {teams}"),
            format!("revanche d'un match libre : {teams}")
        ]
    );
    assert_eq!(w.free_matches, 1);
    assert!(w.matches.iter().all(|m| m.id != free), "match libre absent du brouillon");
    // Semaine finie : ni avertissement ni échange.
    let w = view(&s, season, 1, "2027-01-11T12:00:00Z").await;
    assert!(w.over && w.warnings.is_empty() && w.swappable().is_empty());
}

#[sqlx::test]
async fn brouillon_vide_la_raison_est_affichee(db: PgPool) {
    let (s, season, t) = setup(db, 2, 1).await;
    create_preseason(&s.db, season).await.unwrap();
    generate_due_draft(&s.db, season, 1, at(S1)).await.unwrap();
    assert_eq!(view(&s, season, 1, S1).await.warnings, ["le premier seeding n'est pas enregistré"]);
    save_first_seeding(&s.db, season, &t, &[2], None).await.unwrap();
    assert!(view(&s, season, 1, S1).await.warnings.is_empty(), "plus rien n'empêche de le générer");
}

#[sqlx::test]
async fn echange_apres_publication(db: PgPool) {
    let (s, season, _) = seeded(db, &[2, 3], 2).await;
    draft(&s, season, 1).await;
    publish_week(&s.db, season, 1, at(S1)).await.unwrap();
    let ids = async || -> Vec<Uuid> { sqlx::query_scalar("select id from matches order by id").fetch_all(&s.db).await.unwrap() };
    let w = view(&s, season, 1, S1).await;
    let (m, n) = (w.matches[0].clone(), w.matches[1].clone());
    let swap = async |x, y| swap_teams(&s.db, season, 1, x, y, at(S1)).await;
    // Un fil et un créneau sur le premier match, rien sur le second.
    sqlx::query("update matches set discord_thread_id = '900' where id = $1").bind(m.id).execute(&s.db).await.unwrap();
    let cap = captain(&s, m.team_a_id).await;
    propose_slot(&s.db, m.id, cap, at("2027-01-08T20:00:00Z"), at(S1), Origin::Site).await.unwrap();

    // Un des deux matchs planifié : refus, rien ne bouge.
    staff_set_schedule(&s.db, n.id, at("2027-01-09T20:00:00Z"), cap).await.unwrap();
    let before = ids().await;
    let err = swap(m.team_b_id, n.team_b_id).await;
    assert!(err.as_ref().is_err_and(|e| e.to_string().contains("déjà planifié ou joué")), "{err:?}");
    assert_eq!(ids().await, before);
    assert_eq!(view(&s, season, 1, S1).await.swappable().len(), 3, "match planifié absent du choix, repos présent");
    sqlx::query("update matches set status = 'unscheduled', scheduled_at = null where id = $1")
        .bind(n.id)
        .execute(&s.db)
        .await
        .unwrap();

    swap(m.team_b_id, n.team_b_id).await.unwrap();
    let got = set(&pairs(&s, season, 1).await);
    assert_eq!(got, HashSet::from([pair(m.team_a_id, n.team_b_id), pair(n.team_a_id, m.team_b_id)]));
    assert!(ids().await.iter().all(|id| !before.contains(id)), "matchs recréés : l'ancien fil ne mène nulle part");
    assert_eq!(s.count("select count(*) from slot_proposals").await, 0);
    assert_eq!(s.count("select count(*) from matches where discord_thread_id is not null").await, 0);
    let replaced: Vec<_> = s.events().await.into_iter().filter(|e| e.0 == "match.replaced").collect();
    let week: Uuid = sqlx::query_scalar("select id from weeks where index = 1").fetch_one(&s.db).await.unwrap();
    let payload = serde_json::json!({
        "week_id": week, "thread_id": "900", "announcement_ids": [], "team_a_id": m.team_a_id, "team_b_id": m.team_b_id,
    });
    assert_eq!(replaced, [("match.replaced".to_string(), payload)], "seulement le match qui avait un fil");

    // Avec l'équipe au repos : un seul match change.
    let rest = rest_of(&s, 1).await.unwrap();
    let kept = pairs(&s, season, 1).await.into_iter().find(|p| p.0 != m.team_a_id && p.1 != m.team_a_id).unwrap();
    swap(m.team_a_id, rest).await.unwrap();
    assert_eq!(rest_of(&s, 1).await, Some(m.team_a_id));
    assert!(pairs(&s, season, 1).await.contains(&kept));
}

/// Créneau accepté pendant l'échange : soit le match est planifié et l'échange refusé, soit il a disparu.
#[sqlx::test]
async fn echange_et_planification_simultanes(db: PgPool) {
    let (s, season, _) = seeded(db, &[4], 2).await;
    draft(&s, season, 1).await;
    publish_week(&s.db, season, 1, at(S1)).await.unwrap();
    for _ in 0..5 {
        let w = view(&s, season, 1, S1).await;
        let (m, n) = (&w.matches[0], &w.matches[1]);
        let staff = captain(&s, m.team_a_id).await;
        let (swap, plan) = tokio::join!(
            swap_teams(&s.db, season, 1, m.team_b_id, n.team_b_id, at(S1)),
            staff_set_schedule(&s.db, m.id, at("2027-01-09T20:00:00Z"), staff)
        );
        assert!(swap.is_ok() != plan.is_ok(), "{swap:?} {plan:?}");
        assert_eq!(s.count("select count(*) from matches").await, 2);
        sqlx::query("update matches set status = 'unscheduled', scheduled_at = null").execute(&s.db).await.unwrap();
    }
}

#[sqlx::test]
async fn duree_modifiable_en_cours(db: PgPool) {
    let (s, season, t) = seeded(db, &[2, 2], 2).await;
    draft(&s, season, 1).await;
    publish_week(&s.db, season, 1, at(S1)).await.unwrap();
    let free = free_match(&s, 1, t[0], t[3]).await;
    sqlx::query("update matches set discord_thread_id = '900', nudge_sent_at = now() where id = $1")
        .bind(free)
        .execute(&s.db)
        .await
        .unwrap();
    let resize = async |rounds, now| {
        let c = PreseasonConfig { rounds, first_monday: "2027-01-04".into(), required: false, min_matches: None };
        set_preseason_config(&s.db, season, Some(&c), false, at(now)).await.map_err(|e| e.to_string())
    };
    let deadline = async || splat_db::public::match_page(&s.db, free).await.unwrap().unwrap().deadline.to_jiff();
    let weeks = "select count(*) from weeks where kind = 'preseason'";

    // Pas au-delà de la saison régulière (1er février) ; jusqu'à elle, oui.
    assert!(resize(5, S1).await.unwrap_err().contains("au plus tard au début de la saison régulière"));
    resize(4, S1).await.unwrap();
    assert_eq!((s.count(weeks).await, deadline().await), (4, at("2027-01-31T22:59:59.999Z")));
    assert_eq!(s.count("select count(*) from week_games").await, 14, "cartes déjà définies gardées");
    assert_eq!(s.count("select count(*) from matches where nudge_sent_at is not null").await, 0, "relance à refaire");
    let changed = async || s.events().await.into_iter().filter(|e| e.0 == "preseason.deadline_changed").collect::<Vec<_>>();
    assert_eq!(changed().await, [("preseason.deadline_changed".to_string(), serde_json::json!({ "match_id": free }))]);

    // Match libre planifié en semaine 4 : elle reste. Puis un simple créneau proposé : retiré avec elle.
    let cap = captain(&s, t[0]).await;
    staff_set_schedule(&s.db, free, at("2027-01-27T20:00:00Z"), cap).await.unwrap();
    assert!(resize(3, S1).await.unwrap_err().contains("planifié après la nouvelle fin"));
    sqlx::query("update matches set status = 'unscheduled', scheduled_at = null where id = $1")
        .bind(free)
        .execute(&s.db)
        .await
        .unwrap();
    for day in ["2027-01-27T20:00:00Z", "2027-01-12T20:00:00Z"] {
        propose_slot(&s.db, free, cap, at(day), at(S1), Origin::Site).await.unwrap();
    }
    // Le brouillon d'une semaine retirée part avec elle.
    draft(&s, season, 2).await;
    draft(&s, season, 3).await;
    // Jamais sans confirmation, et rien ne change avant elle.
    assert!(resize(2, S1).await.unwrap_err().contains("le brouillon de la semaine 3 serait supprimé"));
    assert_eq!((s.count(weeks).await, s.count("select count(*) from slot_proposals where status = 'open'").await), (4, 2));
    sqlx::query("update matches set nudge_sent_at = now() where id = $1").bind(free).execute(&s.db).await.unwrap();
    let c = PreseasonConfig { rounds: 2, first_monday: "2027-01-04".into(), required: false, min_matches: None };
    set_preseason_config(&s.db, season, Some(&c), true, at(S1)).await.unwrap();
    assert_eq!(s.count("select count(*) from matches where nudge_sent_at is not null").await, 1, "réduction : relance gardée");
    assert_eq!((s.count(weeks).await, deadline().await), (2, at("2027-01-17T22:59:59.999Z")));
    assert_eq!(s.count("select count(*) from slot_proposals where status = 'open'").await, 1);
    assert_eq!(s.count("select count(*) from matches where preseason_origin = 'proposed'").await, 4);

    // Semaine commencée, qui porte un match libre, publiée : jamais retirée.
    assert!(resize(1, "2027-01-12T12:00:00Z").await.unwrap_err().contains("la semaine 2 a déjà commencé"));
    let late = free_match(&s, 2, t[1], t[2]).await;
    assert!(resize(1, S1).await.unwrap_err().contains("la semaine 2 porte un match libre"));
    sqlx::query("delete from matches where id = $1").bind(late).execute(&s.db).await.unwrap();
    publish_week(&s.db, season, 2, at(S1)).await.unwrap();
    assert!(resize(1, S1).await.unwrap_err().contains("la semaine 2 est publiée"));
    assert_eq!(s.count(weeks).await, 2);
}

/// Sans aucun match, le premier lundi se déplace encore, et les cartes suivent.
#[sqlx::test]
async fn premier_lundi_deplace_avant_tout_match(db: PgPool) {
    let (s, season, _) = seeded(db, &[4], 2).await;
    let c = PreseasonConfig { rounds: 3, first_monday: "2027-01-11".into(), required: false, min_matches: None };
    set_preseason_config(&s.db, season, Some(&c), false, at(S1)).await.unwrap();
    let w = preseason_weeks(&s.db, season, at(S1)).await.unwrap();
    assert_eq!(w.iter().map(|w| w.maps_ready).collect::<Vec<_>>(), [true, true, false]);
    assert_eq!(w[0].starts_at.to_jiff(), at("2027-01-10T23:00:00Z"));
}
