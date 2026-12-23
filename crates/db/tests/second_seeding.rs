//! Comparaison prévu / actuel et validation du second seeding (#223).
mod common;

use common::{Seed, at};
use splat_core::{Game, Mode, Side};
use splat_db::preseason::{create_preseason, generate_week_draft};
use splat_db::preseason_placement::PlacementOutcome;
use splat_db::scores::{Outcome, staff_set_result};
use splat_db::second_seeding::*;
use splat_db::seeding::{insert_late_team, save_first_seeding, seeding_version};
use splat_db::{Error, MatchOrigin};
use sqlx::PgPool;
use uuid::Uuid;

async fn setup(db: PgPool, sizes: &[usize]) -> (Seed, Uuid, Vec<Uuid>, Uuid, Uuid) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "registration", "2027-02-01").await;
    sqlx::query(
        "update seasons set preseason_rounds = 2, preseason_first_monday = '2027-01-04', preseason_required = true where id = $1",
    )
    .bind(season)
    .execute(&s.db)
    .await
    .unwrap();
    let mut teams = vec![];
    for i in 0..sizes.iter().sum() {
        teams.push(s.team_with_players(season, &format!("T{i}"), None, 4).await.0);
    }
    let container = create_preseason(&s.db, season).await.unwrap().division_id;
    let week = sqlx::query_scalar("select id from weeks where index = 1").fetch_one(&s.db).await.unwrap();
    save_first_seeding(&s.db, season, &teams, sizes, None).await.unwrap();
    (s, season, teams, container, week)
}

/// Mardi de la semaine 1 : la pré-saison est en cours.
const NOW: &str = "2027-01-05T12:00:00Z";

/// Publie la dernière semaine (2) : la répartition en divisions s'ouvre.
async fn open(s: &Seed) {
    sqlx::query("update weeks set published_at = now() where kind = 'preseason' and index = 2").execute(&s.db).await.unwrap();
}

fn elo(c: &SeedingComparison, t: Uuid) -> f64 {
    c.teams.iter().find(|x| x.season_team_id == t).unwrap().elo
}

#[sqlx::test]
async fn comparaison_et_correction_d_un_score(db: PgPool) {
    let (s, season, t, container, week) = setup(db, &[2, 2]).await;
    let compare = async || seeding_comparison(&s.db, season).await.unwrap();
    let start = compare().await;
    assert_eq!(start.teams.iter().map(|x| x.season_team_id).collect::<Vec<_>>(), t, "sans match : le classement prévu");
    assert_eq!(start.teams[0].ineligible.as_deref(), Some("0 match joué sur 1 requis"));

    // T3 bat T0 (inattendu), T0 bat T1 (attendu), en match libre.
    let upset = s.played_match(container, week, t[3], t[0], "preseason", "AAAA", None).await;
    let free = s.played_match(container, week, t[0], t[1], "preseason", "AAABA", None).await;
    sqlx::query("update matches set preseason_origin = 'free' where id = $1").bind(free).execute(&s.db).await.unwrap();
    let c = compare().await;
    let t0 = c.teams.iter().find(|x| x.season_team_id == t[0]).unwrap();
    assert_eq!((t0.expected_rank, t0.expected_division, t0.ineligible.as_deref()), (1, 1, None));
    let shown: Vec<_> = t0.matches.iter().map(|m| (m.match_id, m.unexpected, m.score, m.origin, m.week)).collect();
    assert_eq!(shown, [(upset, true, Some((0, 4)), None, 1), (free, false, Some((4, 1)), Some(MatchOrigin::Free), 1)]);
    assert_eq!(t0.matches[0].opponent_name, "T3");
    assert!(elo(&c, t[3]) > elo(&start, t[3]) && elo(&c, t[0]) < elo(&start, t[0]));
    for (i, x) in c.teams.iter().enumerate() {
        assert_eq!((x.current_rank, x.current_division), (i + 1, i / 2 + 1));
    }

    // Score corrigé par le staff : l'Elo change à la lecture suivante.
    let staff = s.user("staff").await;
    let games = (1..=4).map(|number| Game { number, mode: Mode::SZ, stage: "scorch-gorge".into(), winner: Side::B }).collect();
    staff_set_result(&s.db, upset, staff, Outcome::Games(games), None, at("2027-01-07T12:00:00Z")).await.unwrap();
    let fixed = compare().await;
    assert!(elo(&fixed, t[3]) < elo(&c, t[3]));
    assert!(fixed.teams.iter().flat_map(|x| &x.matches).all(|m| !m.unexpected));

    // Forfait : match joué, sans effet sur l'Elo. Brouillon : ni l'un ni l'autre.
    let before = compare().await;
    s.played_match(container, week, t[2], t[3], "preseason", "", Some("A")).await;
    generate_week_draft(&s.db, season, 2, at("2027-01-05T12:00:00Z")).await.unwrap();
    let after = compare().await;
    for id in &t {
        assert_eq!(elo(&after, *id), elo(&before, *id));
    }
    let t2 = after.teams.iter().find(|x| x.season_team_id == t[2]).unwrap();
    assert_eq!((t2.matches.len(), t2.ineligible.as_deref()), (1, None));
}

#[sqlx::test]
async fn validation_cree_les_divisions_manquantes(db: PgPool) {
    let (s, season, t, ..) = setup(db, &[2, 2]).await;
    open(&s).await;
    let d1 = s.division(season, 1).await;
    let validate =
        async |order: &[Uuid], sizes: &[usize]| validate_second_seeding(&s.db, season, order, sizes, None, at(NOW)).await;
    let placement = async || -> Vec<(Uuid, Option<i32>)> {
        sqlx::query_as("select st.id, d.rank from season_teams st left join divisions d on d.id = st.division_id order by st.created_at, st.id")
            .fetch_all(&s.db)
            .await
            .unwrap()
    };
    assert!(matches!(validate(&t, &[4, 1]).await, Err(Error::InvalidSetting(_))));

    // Roster trop petit : tout ou rien, la division créée est annulée aussi.
    let small = s.team_with_players(season, "Petite", None, 3).await.0;
    let with_small = [t[0], t[1], small];
    assert!(matches!(validate(&with_small, &[1, 2]).await, Err(Error::RosterTooSmall { .. })));
    assert_eq!(s.count("select count(*) from divisions where kind = 'division'").await, 1);
    assert!(s.events().await.is_empty());

    let out = validate(&[t[3], t[1], t[0], t[2]], &[1, 3]).await.unwrap();
    assert_eq!(out, PlacementOutcome { placed: 4, unplaced: 0, ..Default::default() });
    assert_eq!(placement().await, [(t[0], Some(2)), (t[1], Some(2)), (t[2], Some(2)), (t[3], Some(1)), (small, None)]);
    assert_eq!(s.count("select count(*) from divisions where kind = 'division' and name = 'Division 2'").await, 1);
    assert_eq!(s.events().await.len(), 1, "salons de la nouvelle division seulement");

    // Absente de la liste : remise « à placer ». Rejouer ne recrée rien.
    let out = validate(&[t[3], t[1], t[0]], &[1, 2]).await.unwrap();
    assert_eq!(out, PlacementOutcome { placed: 0, unplaced: 1, ..Default::default() });
    assert_eq!(s.count("select count(*) from divisions where kind = 'division'").await, 2);

    // Limites : calendrier généré, statut de la saison.
    // Aucune affectation ni division ne subsiste après une erreur.
    let before = placement().await;
    s.week(d1, 1, "regular").await;
    assert!(matches!(validate(&t, &[2, 2]).await, Err(Error::ScheduleExists)));
    assert_eq!(placement().await, before);
    s.set_status(season, "running").await;
    assert!(matches!(validate(&t, &[1, 1, 2]).await, Err(Error::SeasonNotEditable(_))), "pas de nouvelle division en saison");
    assert_eq!(placement().await, before);
    for status in ["draft", "finished"] {
        s.set_status(season, status).await;
        assert!(matches!(validate(&t, &[2, 2]).await, Err(Error::SeasonNotEditable(_))), "{status}");
        assert_eq!(placement().await, before, "{status}");
    }
    assert_eq!(s.count("select count(*) from divisions where kind = 'division'").await, 2);
}

#[sqlx::test]
async fn divisions_en_trop_signalees_et_conservees(db: PgPool) {
    let (s, season, t, ..) = setup(db, &[3, 3]).await;
    open(&s).await;
    let mut divisions = vec![];
    for rank in 1..=4 {
        divisions.push(s.division(season, rank).await);
    }
    // D4 a une équipe avant la validation : elle est vidée, pas supprimée.
    sqlx::query("update season_teams set division_id = $2 where id = $1")
        .bind(t[0])
        .bind(divisions[3])
        .execute(&s.db)
        .await
        .unwrap();
    let out = validate_second_seeding(&s.db, season, &t, &[3, 3], None, at(NOW)).await.unwrap();
    assert_eq!((out.placed, out.unplaced), (6, 0));
    assert_eq!(out.empty_divisions, [(divisions[2], "D3".to_string()), (divisions[3], "D4".to_string())]);
    assert_eq!(s.count("select count(*) from divisions where kind = 'division'").await, 4);
    let left = "select count(*) from season_teams st join divisions d on d.id = st.division_id where d.rank > 2";
    assert_eq!(s.count(left).await, 0);
}

#[sqlx::test]
async fn sans_pre_saison(db: PgPool) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "registration", "2027-02-01").await;
    let a = s.team_with_players(season, "A", None, 4).await.0;
    assert!(matches!(seeding_comparison(&s.db, season).await, Err(Error::PreseasonSeedingMissing)));
    let out = validate_second_seeding(&s.db, season, &[a], &[1], None, at(NOW)).await.unwrap();
    assert_eq!(out, PlacementOutcome { placed: 1, unplaced: 0, ..Default::default() });
}

/// La répartition s'ouvre à la publication de la semaine d'index égal à la durée, et se referme si la durée est allongée.
#[sqlx::test]
async fn repartition_ouverte_a_la_publication_de_la_derniere_semaine(db: PgPool) {
    let (s, season, t, container, week) = setup(db, &[2, 2]).await;
    let late = s.team_with_players(season, "Hors seeding", None, 4).await.0;
    let all = [t[0], t[1], t[2], t[3], late];
    let validate = async |sizes: &[usize]| validate_second_seeding(&s.db, season, &all, sizes, None, at(NOW)).await;
    let state = async || distribution(&s.db, season, at(NOW)).await.unwrap();
    let publish = async |index: i32| {
        sqlx::query("update weeks set published_at = now() where kind = 'preseason' and index = $1")
            .bind(index)
            .execute(&s.db)
            .await
            .unwrap();
    };
    let rounds = async |n: i32| {
        sqlx::query("update seasons set preseason_rounds = $1").bind(n).execute(&s.db).await.unwrap();
    };
    let closed = async || matches!(validate(&[2, 3]).await, Err(Error::PreseasonDistributionClosed));

    assert!(closed().await);
    publish(1).await;
    assert!(closed().await, "seule la semaine 1 est publiée");
    // Restent à jouer : le match libre, pas le match validé, ni le brouillon de la semaine 2.
    s.played_match(container, week, t[0], t[1], "preseason", "AAAA", None).await;
    generate_week_draft(&s.db, season, 2, at("2027-01-05T12:00:00Z")).await.unwrap();
    sqlx::query(
        "insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id, kind, preseason_origin)
         select organization_id, division_id, id, id, $2, $3, 'preseason', 'free' from weeks where id = $1",
    )
    .bind(week)
    .bind(t[0])
    .bind(late)
    .execute(&s.db)
    .await
    .unwrap();
    assert_eq!(state().await, Distribution { open: false, last_week: Some(2), remaining: 1 });
    assert_eq!(s.count("select count(*) from divisions where kind = 'division'").await, 0, "rien n'est écrit");

    publish(2).await;
    assert_eq!(state().await, Distribution { open: true, last_week: Some(2), remaining: 3 });
    assert_eq!(validate(&[2, 3]).await.unwrap().placed, 5, "équipe hors seeding comprise");
    assert_eq!(validate(&[3, 2]).await.unwrap().placed, 1, "modifiable");

    rounds(3).await;
    assert!(closed().await);
    assert_eq!(s.count("select count(*) from season_teams where division_id is not null").await, 5, "l'enregistré reste");
    rounds(2).await;
    assert!(state().await.open);
}

/// Jamais publiée, la dernière semaine ouvre quand même la répartition à sa fin, que les semaines soient créées ou non.
#[sqlx::test]
async fn repartition_ouverte_a_la_fin_de_la_derniere_semaine_non_publiee(db: PgPool) {
    let (s, season, t, ..) = setup(db, &[2, 2]).await;
    let validate = async |now: &str| validate_second_seeding(&s.db, season, &t, &[2, 2], None, at(now)).await;
    // Fin de la semaine 2 : lundi 18 janvier 00:00 à Paris, moins 1 ms.
    let (before, end) = ("2027-01-17T22:59:59.998Z", "2027-01-17T22:59:59.999Z");
    for created in [true, false] {
        if !created {
            sqlx::query("update season_teams set division_id = null").execute(&s.db).await.unwrap();
            sqlx::query("delete from divisions where kind = 'preseason'").execute(&s.db).await.unwrap();
        }
        assert!(!distribution(&s.db, season, at(before)).await.unwrap().open, "semaines créées : {created}");
        assert!(matches!(validate(before).await, Err(Error::PreseasonDistributionClosed)));
        assert!(distribution(&s.db, season, at(end)).await.unwrap().open, "semaines créées : {created}");
        assert_eq!(validate(end).await.unwrap().placed, 4);
    }
}

/// La répartition ouverte n'empêche pas d'ajouter une équipe au seeding : ses matchs libres comptent alors dans l'Elo.
#[sqlx::test]
async fn ajout_au_seeding_apres_l_ouverture_de_la_repartition(db: PgPool) {
    let (s, season, t, container, week) = setup(db, &[2, 2]).await;
    open(&s).await;
    sqlx::query("update seasons set preseason_seeding_frozen_at = now()").execute(&s.db).await.unwrap();
    let late = s.team_with_players(season, "Tardive", None, 4).await.0;
    let free = s.played_match(container, week, late, t[0], "preseason", "AAAA", None).await;
    sqlx::query("update matches set preseason_origin = 'free' where id = $1").bind(free).execute(&s.db).await.unwrap();
    assert!(distribution(&s.db, season, at(NOW)).await.unwrap().open);
    let before = seeding_comparison(&s.db, season).await.unwrap();
    assert!(before.teams.iter().all(|x| x.matches.is_empty()), "hors seeding : match pas compté");

    insert_late_team(&s.db, season, late, 2, 3, None).await.unwrap();
    let after = seeding_comparison(&s.db, season).await.unwrap();
    assert!(elo(&after, t[0]) < elo(&before, t[0]));
    let x = after.teams.iter().find(|x| x.season_team_id == late).unwrap();
    assert!(x.expected_rank == 5 && x.current_rank < 5 && x.matches.len() == 1);
}

/// Deux admins partis du même état : le second est refusé, rien n'est écrasé.
#[sqlx::test]
async fn modification_concurrente_refusee(db: PgPool) {
    let (s, season, t, ..) = setup(db, &[2, 2]).await;
    let version = async || seeding_version(&s.db, season).await.unwrap();
    let v = version().await;
    // Une inscription ne gêne pas ; un nouvel ordre, si.
    let late = s.team_with_players(season, "Tardive", None, 4).await.0;
    save_first_seeding(&s.db, season, &[t[1], t[0], t[2], t[3]], &[2, 2], Some(&v)).await.unwrap();
    assert!(matches!(save_first_seeding(&s.db, season, &t, &[2, 2], Some(&v)).await, Err(Error::SeedingConflict)));
    assert!(matches!(insert_late_team(&s.db, season, late, 1, 1, Some(&v)).await, Err(Error::SeedingConflict)));
    // Double clic : la base contient déjà exactement cette liste. Mêmes places mais autres limites : conflit.
    let same = [t[1], t[0], t[2], t[3]];
    save_first_seeding(&s.db, season, &same, &[2, 2], Some(&v)).await.unwrap();
    assert!(matches!(save_first_seeding(&s.db, season, &same, &[3, 1], Some(&v)).await, Err(Error::SeedingConflict)));
    let v = version().await;
    save_first_seeding(&s.db, season, &[t[1], t[0], t[2], t[3]], &[1, 3], Some(&v)).await.unwrap();
    assert_ne!(version().await, v, "les effectifs comptent aussi");

    open(&s).await;
    let v = version().await;
    validate_second_seeding(&s.db, season, &t, &[2, 2], Some(&v), at(NOW)).await.unwrap();
    let again = validate_second_seeding(&s.db, season, &t, &[2, 2], Some(&v), at(NOW)).await.unwrap();
    assert_eq!((again.placed, again.unplaced), (0, 0));
    let r = validate_second_seeding(&s.db, season, &t, &[4], Some(&v), at(NOW)).await;
    assert!(matches!(r, Err(Error::SeedingConflict)));
    assert_eq!(
        s.count("select count(*) from season_teams st join divisions d on d.id = st.division_id where d.rank = 2").await,
        2
    );

    // Insertion tardive rejouée.
    let v = version().await;
    for _ in 0..2 {
        insert_late_team(&s.db, season, late, 2, 1, Some(&v)).await.unwrap();
    }
    assert!(matches!(insert_late_team(&s.db, season, late, 1, 1, Some(&v)).await, Err(Error::SeedingConflict)));
    assert_eq!(s.count("select count(*) from season_teams where preseason_seed is not null").await, 5);
}

/// Un roster descendu sous le minimum bloque la validation, même si l'équipe ne change pas de division, sauf dans une
/// division au calendrier généré.
#[sqlx::test]
async fn roster_minimum_de_toutes_les_equipes_placees(db: PgPool) {
    let (s, season, t, ..) = setup(db, &[2, 2]).await;
    open(&s).await;
    validate_second_seeding(&s.db, season, &t, &[2, 2], None, at(NOW)).await.unwrap();
    sqlx::query(
        "update roster_entries set left_at = now() where id = (select id from roster_entries where season_team_id = $1 limit 1)",
    )
    .bind(t[0])
    .execute(&s.db)
    .await
    .unwrap();
    let r = validate_second_seeding(&s.db, season, &[t[0], t[1], t[2]], &[2, 1], None, at(NOW)).await;
    assert!(matches!(r, Err(Error::RosterTooSmall { season_team_id, size: 3 }) if season_team_id == t[0]));
    assert_eq!(s.count("select count(*) from season_teams where division_id is not null").await, 4);

    // Calendrier de D1 généré : son équipe incomplète n'en sort plus, elle ne bloque pas la validation de D2.
    let d1: Uuid = sqlx::query_scalar("select id from divisions where rank = 1").fetch_one(&s.db).await.unwrap();
    s.week(d1, 1, "regular").await;
    let out = validate_second_seeding(&s.db, season, &t[..3], &[2, 1], None, at(NOW)).await.unwrap();
    assert_eq!((out.placed, out.unplaced), (0, 1));
    // Les autres divisions restent contrôlées.
    sqlx::query("update roster_entries set left_at = now() where season_team_id = $1").bind(t[2]).execute(&s.db).await.unwrap();
    let r = validate_second_seeding(&s.db, season, &t, &[2, 2], None, at(NOW)).await;
    assert!(matches!(r, Err(Error::RosterTooSmall { season_team_id, .. }) if season_team_id == t[2]));
}

/// Une équipe incomplète garde sa place prévue : sans match, elle ne change ni l'ordre ni la zone des autres.
#[sqlx::test]
async fn equipe_incomplete_dans_le_premier_seeding(db: PgPool) {
    let (s, season, t, container, week) = setup(db, &[2, 2]).await;
    let small = s.team_with_players(season, "Petite", None, 3).await.0;
    save_first_seeding(&s.db, season, &[t[0], small, t[1], t[2], t[3]], &[3, 2], None).await.unwrap();
    let ranks = async || -> Vec<(Uuid, usize, usize)> {
        let c = seeding_comparison(&s.db, season).await.unwrap();
        c.teams.iter().map(|x| (x.season_team_id, x.current_rank, x.current_division)).collect()
    };
    assert_eq!(ranks().await, [(t[0], 1, 1), (small, 2, 1), (t[1], 3, 1), (t[2], 4, 2), (t[3], 5, 2)]);
    // Le brouillon l'écarte, avec un avertissement.
    let d = generate_week_draft(&s.db, season, 1, at("2027-01-04T08:00:00Z")).await.unwrap();
    assert!(d.matches == 2 && d.warnings.iter().any(|w| w.contains("Petite")), "{d:?}");
    // Les résultats des autres ne bougent pas son Elo.
    let elo_before = elo(&seeding_comparison(&s.db, season).await.unwrap(), small);
    s.played_match(container, week, t[3], t[2], "preseason", "AAAA", None).await;
    let c = seeding_comparison(&s.db, season).await.unwrap();
    assert!((elo(&c, small) - elo_before).abs() < 1e-6);
    assert!(elo(&c, t[3]) > elo(&c, t[2]));
}
