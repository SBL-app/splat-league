//! Éligibilité après la pré-saison et forçage par l'admin (SPEC §16).
mod common;

use common::{Seed, at};
use splat_db::Error;
use splat_db::preseason::create_preseason;
use splat_db::preseason_placement::{set_preseason_eligibility_override, warn_unreachable_minimum};
use splat_db::second_seeding::seeding_comparison;
use splat_db::seeding::save_first_seeding;
use sqlx::PgPool;
use uuid::Uuid;

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn motifs_et_forcage(db: PgPool) {
    let s = Seed::new(db).await;
    let season = s.season("S1", "registration", "2027-02-01").await;
    sqlx::query(
        "update seasons set preseason_rounds = 2, preseason_first_monday = '2027-01-04', preseason_required = true,
                preseason_min_matches = 2 where id = $1",
    )
    .bind(season)
    .execute(&s.db)
    .await
    .unwrap();
    let mut t = vec![];
    for i in 0..3 {
        t.push(s.team_with_players(season, &format!("T{i}"), None, 4).await.0);
    }
    let container = create_preseason(&s.db, season).await.unwrap().division_id;
    let weeks: Vec<Uuid> = sqlx::query_scalar("select id from weeks where division_id = $1 order by index")
        .bind(container)
        .fetch_all(&s.db)
        .await
        .unwrap();
    save_first_seeding(&s.db, season, &t, &[3], None).await.unwrap();
    // T0 : 2 matchs ; T1 : 1 match et 1 repos, qui ne compte pas ; T2 : 1 match ; tardive : hors du seeding.
    s.played_match(container, weeks[0], t[0], t[1], "preseason", "AAAA", None).await;
    s.played_match(container, weeks[1], t[0], t[2], "preseason", "AAAA", None).await;
    sqlx::query("insert into preseason_byes (organization_id, week_id, season_team_id) values ($1, $2, $3)")
        .bind(s.org)
        .bind(weeks[1])
        .bind(t[1])
        .execute(&s.db)
        .await
        .unwrap();
    let late = s.team_with_players(season, "Tardive", None, 4).await.0;

    let verdicts = async || {
        let c = seeding_comparison(&s.db, season).await.unwrap();
        let ranked = c.teams.into_iter().map(|t| (t.season_team_id, t.ineligible, t.forced));
        let mut v: Vec<_> = ranked.chain(c.unranked.into_iter().map(|t| (t.season_team_id, t.ineligible, t.forced))).collect();
        v.sort_by_key(|(id, ..)| [t[0], t[1], t[2], late].iter().position(|x| x == id));
        v
    };
    let reason = |n: &str| Some(format!("{n} sur 2 requis"));
    let one = reason("1 match joué");
    assert_eq!(
        verdicts().await,
        [(t[0], None, false), (t[1], one.clone(), false), (t[2], one.clone(), false), (late, reason("0 match joué"), false)]
    );

    let admin = s.user("admin").await;
    for id in [t[2], late] {
        set_preseason_eligibility_override(&s.db, season, id, true, admin).await.unwrap();
    }
    let v = verdicts().await;
    assert_eq!(v[1..], [(t[1], one, false), (t[2], None, true), (late, None, true)]);

    // Retrait du forçage : colonnes remises à NULL (check de #20).
    set_preseason_eligibility_override(&s.db, season, t[2], false, admin).await.unwrap();
    let (by, at): (Option<Uuid>, Option<jiff_sqlx::Timestamp>) =
        sqlx::query_as("select preseason_forced_by, preseason_forced_at from season_teams where id = $1")
            .bind(t[2])
            .fetch_one(&s.db)
            .await
            .unwrap();
    assert!(by.is_none() && at.is_none());

    // Équipe inconnue ou d'une autre saison, roster incomplet, saison commencée : refusés.
    let other = s.season("S2", "registration", "2027-06-07").await;
    let foreign = s.team_with_players(other, "X", None, 4).await.0;
    for id in [Uuid::new_v4(), foreign] {
        let r = set_preseason_eligibility_override(&s.db, season, id, true, admin).await;
        assert!(matches!(r, Err(Error::UnknownSeasonTeam(_))));
    }
    assert_eq!(s.count("select count(*) from season_teams where preseason_forced").await, 1);
    let small = s.team_with_players(season, "Petite", None, 3).await.0;
    let r = set_preseason_eligibility_override(&s.db, season, small, true, admin).await;
    assert!(matches!(r, Err(Error::RosterTooSmall { size: 3, .. })));
    s.set_status(season, "running").await;
    let r = set_preseason_eligibility_override(&s.db, season, t[1], true, admin).await;
    assert!(matches!(r, Err(Error::SeasonNotEditable(_))));
}

/// Pré-saison de 3 semaines, minimum 2 (lundis 4, 11 et 18 janvier), semaines créées. Renvoie (saison, conteneur, semaines).
async fn three_weeks(s: &Seed) -> (Uuid, Uuid, Vec<Uuid>) {
    let season = s.season("S1", "registration", "2027-02-01").await;
    sqlx::query("update seasons set preseason_rounds = 3, preseason_first_monday = '2027-01-04' where id = $1")
        .bind(season)
        .execute(&s.db)
        .await
        .unwrap();
    let container = create_preseason(&s.db, season).await.unwrap().division_id;
    let weeks = sqlx::query_scalar("select id from weeks where division_id = $1 order by index")
        .bind(container)
        .fetch_all(&s.db)
        .await
        .unwrap();
    (season, container, weeks)
}

async fn proposed(s: &Seed, container: Uuid, week: Uuid, a: Uuid, b: Uuid, status: &str) {
    sqlx::query(
        "insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id, kind, status,
                              preseason_origin, preseason_intent)
         values ($1, $2, $3, $3, $4, $5, 'preseason', $6::match_status, 'proposed', 'confirm_level')",
    )
    .bind(s.org)
    .bind(container)
    .bind(week)
    .bind(a)
    .bind(b)
    .bind(status)
    .execute(&s.db)
    .await
    .unwrap();
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn minimum_hors_d_atteinte_signale_une_fois(db: PgPool) {
    let s = Seed::new(db).await;
    let (season, container, weeks) = three_weeks(&s).await;
    let mut t = vec![];
    for i in 0..5 {
        t.push(s.team_with_players(season, &format!("T{i}"), None, 4).await.0);
    }
    let warned = async || -> Vec<(Uuid, serde_json::Value)> {
        let all = s.events().await.into_iter().filter(|e| e.0 == "preseason.minimum_unreachable");
        all.map(|e| (e.1["season_team_id"].as_str().unwrap().parse().unwrap(), e.1)).collect()
    };
    save_first_seeding(&s.db, season, &t, &[5], None).await.unwrap();
    // Semaine 1 : T0-T1 et T2-T3 non joués, T4 au repos. Il reste 2 semaines : minimum encore possible.
    s.publish(weeks[0]).await;
    proposed(&s, container, weeks[0], t[0], t[1], "not_played").await;
    proposed(&s, container, weeks[0], t[2], t[3], "not_played").await;
    let w2 = at("2027-01-12T10:00:00Z");
    // Brouillon de la semaine 2 où T0 est au repos : pas publié, donc rien ne filtre.
    proposed(&s, container, weeks[1], t[1], t[2], "unscheduled").await;
    proposed(&s, container, weeks[1], t[3], t[4], "unscheduled").await;
    assert_eq!(warn_unreachable_minimum(&s.db, w2).await.unwrap(), 0);

    // Publiée : T0 n'a plus que la semaine 3. Une équipe forcée ou déjà signalée ne l'est pas.
    s.publish(weeks[1]).await;
    assert_eq!(warn_unreachable_minimum(&s.db, w2).await.unwrap(), 1);
    assert_eq!(warn_unreachable_minimum(&s.db, w2).await.unwrap(), 0);
    let expected = serde_json::json!({ "season_id": season, "season_team_id": t[0], "played": 0, "min": 2, "over": false });
    assert_eq!(warned().await, [(t[0], expected)]);

    // T3 a joué un match libre : 1 joué et, en semaine 3, 1 possible. Les autres ont raté la semaine 2 ; T4 est forcée.
    sqlx::query("update matches set status = 'not_played' where week_id = $1").bind(weeks[1]).execute(&s.db).await.unwrap();
    let free = s.played_match(container, weeks[1], t[3], t[0], "preseason", "AAAA", None).await;
    sqlx::query("update matches set preseason_origin = 'free' where id = $1").bind(free).execute(&s.db).await.unwrap();
    let admin = s.user("admin").await;
    set_preseason_eligibility_override(&s.db, season, t[4], true, admin).await.unwrap();
    assert_eq!(warn_unreachable_minimum(&s.db, at("2027-01-18T10:00:00Z")).await.unwrap(), 2);
    let mut ids: Vec<Uuid> = warned().await[1..].iter().map(|w| w.0).collect();
    ids.sort();
    let mut both = [t[1], t[2]];
    both.sort();
    assert_eq!(ids, both);

    // Semaine 3 jamais publiée et pré-saison finie : T3 reste à 1 sur 2.
    assert_eq!(warn_unreachable_minimum(&s.db, at("2027-01-25T10:00:00Z")).await.unwrap(), 1);
    let last = warned().await.pop().unwrap();
    assert_eq!((last.0, &last.1["played"], &last.1["over"]), (t[3], &1.into(), &true.into()));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn minimum_nul_jamais_signale(db: PgPool) {
    let s = Seed::new(db).await;
    let (season, ..) = three_weeks(&s).await;
    s.team_with_players(season, "A", None, 4).await;
    sqlx::query("update seasons set preseason_min_matches = 0").execute(&s.db).await.unwrap();
    assert_eq!(warn_unreachable_minimum(&s.db, at("2027-01-25T10:00:00Z")).await.unwrap(), 0);
}

/// Minimum 2, semaines 1 et 2 publiées sans match pour A : il ne lui reste que la semaine 3. Renvoie (saison, conteneur,
/// semaines, A, B) ; l'équipe B est à l'éligibilité forcée, seule A peut être signalée.
async fn one_week_left(s: &Seed) -> (Uuid, Uuid, Vec<Uuid>, Uuid, Uuid) {
    let (season, container, weeks) = three_weeks(s).await;
    let (a, b) = (s.team_with_players(season, "A", None, 4).await.0, s.team_with_players(season, "B", None, 4).await.0);
    let admin = s.user("admin").await;
    set_preseason_eligibility_override(&s.db, season, b, true, admin).await.unwrap();
    for w in &weeks[..2] {
        s.publish(*w).await;
    }
    (season, container, weeks, a, b)
}

async fn free_match(s: &Seed, container: Uuid, week: Uuid, a: Uuid, b: Uuid, status: &str) -> Uuid {
    sqlx::query_scalar(
        "insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id, kind, status,
                              preseason_origin, scheduled_at)
         values ($1, $2, $3, $3, $4, $5, 'preseason', $6::match_status, 'free', '2027-01-23T20:00:00Z') returning id",
    )
    .bind(s.org)
    .bind(container)
    .bind(week)
    .bind(a)
    .bind(b)
    .bind(status)
    .fetch_one(&s.db)
    .await
    .unwrap()
}

/// Un match libre accepté compte tant qu'il peut se jouer ou se valider, même après sa semaine d'acceptation.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn match_libre_en_cours_compte_comme_possible(db: PgPool) {
    let s = Seed::new(db).await;
    let (_, container, weeks, a, b) = one_week_left(&s).await;
    let m = free_match(&s, container, weeks[1], a, b, "scheduled").await;
    let w3 = at("2027-01-19T10:00:00Z");
    for status in ["unscheduled", "scheduled", "in_progress", "awaiting_validation", "disputed", "staff_decision"] {
        sqlx::query("update matches set status = $2::match_status where id = $1")
            .bind(m)
            .bind(status)
            .execute(&s.db)
            .await
            .unwrap();
        assert_eq!(warn_unreachable_minimum(&s.db, w3).await.unwrap(), 0, "{status}");
    }
    sqlx::query("update matches set status = 'not_played' where id = $1").bind(m).execute(&s.db).await.unwrap();
    assert_eq!(warn_unreachable_minimum(&s.db, w3).await.unwrap(), 1);
    assert_eq!(warn_unreachable_minimum(&s.db, w3).await.unwrap(), 0);
    let events = s.events().await;
    assert_eq!((events.len(), &events[0].1["season_team_id"]), (1, &serde_json::json!(a)));
}

/// Match libre resté « planifié » après l'échéance (tâche d'échéance pas encore passée) : plus possible.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn match_libre_echu_ne_compte_plus(db: PgPool) {
    let s = Seed::new(db).await;
    let (season, container, weeks, a, b) = one_week_left(&s).await;
    save_first_seeding(&s.db, season, &[a, b], &[2], None).await.unwrap();
    s.publish(weeks[2]).await;
    s.played_match(container, weeks[2], a, b, "preseason", "AAAA", None).await;
    free_match(&s, container, weeks[1], a, b, "scheduled").await;
    assert_eq!(warn_unreachable_minimum(&s.db, at("2027-01-24T22:59:00Z")).await.unwrap(), 0);
    assert_eq!(warn_unreachable_minimum(&s.db, at("2027-01-24T23:00:00Z")).await.unwrap(), 1);
}

/// L'alerte annonce les matchs que compte l'éligibilité : forfaits compris, équipes hors du seeding exclues. Un match
/// contre une équipe pas encore placée comptera ensuite : il reste possible, sans fausse alerte.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn matchs_comptes_comme_l_eligibilite(db: PgPool) {
    let s = Seed::new(db).await;
    let (season, container, weeks, a, b) = one_week_left(&s).await;
    save_first_seeding(&s.db, season, &[a, b], &[2], None).await.unwrap();
    sqlx::query("update seasons set preseason_min_matches = 3").execute(&s.db).await.unwrap();
    let late = s.team_with_players(season, "Tardive", None, 4).await.0;
    let admin = s.user("staff").await;
    set_preseason_eligibility_override(&s.db, season, late, true, admin).await.unwrap();
    // A gagne ou perd par forfait : compté dans les deux cas.
    s.played_match(container, weeks[0], a, b, "preseason", "", Some("A")).await;
    let other = s.played_match(container, weeks[1], a, late, "preseason", "AAAA", None).await;
    let w3 = at("2027-01-19T10:00:00Z");
    assert_eq!(warn_unreachable_minimum(&s.db, w3).await.unwrap(), 0, "1 forfait, 1 à compter, 1 semaine");

    sqlx::query("update weeks set published_at = starts_at").execute(&s.db).await.unwrap();
    assert_eq!(warn_unreachable_minimum(&s.db, w3).await.unwrap(), 1);
    let played = s.events().await[0].1["played"].as_i64().unwrap();
    let c = seeding_comparison(&s.db, season).await.unwrap();
    let team = c.teams.iter().find(|t| t.season_team_id == a).unwrap();
    assert_eq!(team.ineligible.as_deref(), Some("1 match joué sur 3 requis"));
    assert_eq!(played, team.matches.iter().filter(|m| m.score.is_some()).count() as i64);
    assert!(team.matches.iter().all(|m| m.match_id != other));
}
