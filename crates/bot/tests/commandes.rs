#[path = "../../db/tests/common/mod.rs"]
mod common;

use common::{Seed, at};
use splat_bot::NOT_CONFIGURED;
use splat_bot::commandes::*;
use sqlx::PgPool;

const SITE: &str = "https://site.test";

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn inscription_cree_le_compte_puis_renvoie_vers_pseudo(db: PgPool) {
    let now = at("2026-12-01T10:00:00Z");
    let bad = inscription_reply(&db, "d1", "alice", "abc", SITE, now).await.unwrap();
    assert_eq!(bad.text, INVALID_NAME);
    assert!(bad.ephemeral);
    // pseudo invalide : aucun compte créé
    assert_eq!(sqlx::query_scalar::<_, i64>("select count(*) from users").fetch_one(&db).await.unwrap(), 0);

    let ok = inscription_reply(&db, "d1", "alice", "Alice#1234", SITE, now).await.unwrap();
    assert!(ok.ephemeral && ok.text.contains("Alice#1234") && ok.text.contains(SITE));
    let again = inscription_reply(&db, "d1", "alice", "Autre#9999", SITE, now).await.unwrap();
    assert!(again.text.contains("déjà") && again.text.contains("Alice#1234") && again.text.contains("/pseudo"));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn pseudo_change_garde_lhistorique_et_refuse_linvalide(db: PgPool) {
    let t1 = at("2026-12-01T10:00:00Z");
    assert_eq!(pseudo_reply(&db, "d1", "alice", "Alice#12", t1).await.unwrap().text, INVALID_NAME);
    assert!(pseudo_reply(&db, "d1", "alice", "Alice#1234", t1).await.unwrap().text.contains("mis à jour"));
    assert!(pseudo_reply(&db, "d1", "alice", "Alice#1234", t1).await.unwrap().text.contains("déjà"));
    pseudo_reply(&db, "d1", "alice", "Nouveau#0001", at("2026-12-02T10:00:00Z")).await.unwrap();
    let user = splat_db::players::user_id_by_discord_id(&db, "d1").await.unwrap().unwrap();
    assert_eq!(splat_db::players::in_game_name_history(&db, user).await.unwrap().len(), 2);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn equipe_listee_ou_message_sans_equipe(db: PgPool) {
    let s = Seed::new(db.clone()).await;
    assert_eq!(equipe_reply(&db, "inconnu", "d-x", SITE).await.unwrap().text, NOT_CONFIGURED);
    let season = s.season("S1", "running", "2026-11-02").await;
    let div = s.division(season, 1).await;
    s.team_with_players(season, "Calmars", Some(div), 3).await;

    let none = equipe_reply(&db, "g1", "d-inconnu", SITE).await.unwrap();
    assert!(none.text.contains("pas d'équipe") && none.text.contains(SITE));

    let r = equipe_reply(&db, "g1", "d-Calmars1", SITE).await.unwrap();
    assert!(r.ephemeral && r.title.is_some());
    for needle in ["Calmars", "D1", "Calmars0#0001", "Calmars2#0001", "(capitaine)", SITE] {
        assert!(r.text.contains(needle), "{needle} absent de {}", r.text);
    }
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn classement_par_defaut_explicite_et_cas_derreur(db: PgPool) {
    let s = Seed::new(db.clone()).await;
    assert_eq!(classement_reply(&db, "inconnu", "d-x", None, SITE).await.unwrap().text, NOT_CONFIGURED);
    let draft = s.season("S0", "registration", "2026-09-07").await;
    s.division(draft, 1).await;
    assert_eq!(classement_reply(&db, "g1", "d-x", None, SITE).await.unwrap().text, NO_RUNNING_SEASON);

    let season = s.season("S1", "running", "2026-11-02").await;
    let (d1, d2) = (s.division(season, 1).await, s.division(season, 2).await);
    let (a, _) = s.team_with_players(season, "Alpha", Some(d1), 1).await;
    let (b, _) = s.team_with_players(season, "Beta", Some(d1), 1).await;
    s.team_with_players(season, "Gamma", Some(d2), 1).await;
    let week = s.week(d1, 1, "regular").await;
    s.played_match(d1, week, a, b, "regular", "AAAA", None).await;

    let own = classement_reply(&db, "g1", "d-Alpha0", None, SITE).await.unwrap();
    assert!(!own.ephemeral);
    assert!(own.text.contains("Alpha") && own.text.contains("Beta") && !own.text.contains("Gamma"));
    assert!(own.text.contains(&format!("{SITE}/divisions/{d1}")));
    assert!(own.text.lines().any(|l| l.trim_start().starts_with("1 Alpha")), "{}", own.text);

    let explicit = classement_reply(&db, "g1", "d-inconnu", Some(&d2.to_string()), SITE).await.unwrap();
    assert!(!explicit.ephemeral && explicit.text.contains("Gamma"));

    let no_team = classement_reply(&db, "g1", "d-inconnu", None, SITE).await.unwrap();
    assert_eq!((no_team.text.as_str(), no_team.ephemeral), (NO_DIVISION, true));
    let bad = classement_reply(&db, "g1", "d-x", Some("pas-un-uuid"), SITE).await.unwrap();
    assert_eq!((bad.text.as_str(), bad.ephemeral), (UNKNOWN_DIVISION, true));
    // division d'une saison non en cours : refusée
    let old = s.division(draft, 2).await;
    assert_eq!(classement_reply(&db, "g1", "d-x", Some(&old.to_string()), SITE).await.unwrap().text, UNKNOWN_DIVISION);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn autocompletion_filtree_sur_la_saison_en_cours(db: PgPool) {
    let s = Seed::new(db.clone()).await;
    let old = s.season("S0", "finished", "2026-01-05").await;
    s.division(old, 1).await;
    assert!(division_choices(&db, "g1", "").await.unwrap().is_empty());
    let season = s.season("S1", "running", "2026-11-02").await;
    for rank in 1..=3 {
        s.division(season, rank).await;
    }
    let all = division_choices(&db, "g1", "").await.unwrap();
    assert_eq!(all.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["D1", "D2", "D3"]);
    let one = division_choices(&db, "g1", " d2 ").await.unwrap();
    assert_eq!(one.len(), 1);
    assert_eq!(one[0].0, "D2");
    assert!(division_choices(&db, "g1", "zzz").await.unwrap().is_empty());
    assert!(division_choices(&db, "inconnu", "").await.unwrap().is_empty());
}
