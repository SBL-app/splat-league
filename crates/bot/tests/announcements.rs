use std::sync::{Arc, Mutex};

use jiff::Timestamp;
use serde_json::json;
use splat_bot::announcements::{Env, register};
use splat_bot::events::{Registry, process_batch};
use splat_bot::messages::{Message, Messenger};
use splat_core::Side;
use splat_db::bot_events::enqueue_bot_event;
use splat_db::scores::{Outcome, auto_validate_scores, confirm_score, contest_score, staff_set_result};
use sqlx::PgPool;
use tokio::sync::watch;
use uuid::Uuid;

/// Discord factice : tout ce qui est envoyé, `(cible, message)`. Les messages privés ont la cible `dm:<id>`.
#[derive(Clone, Default)]
struct Fake(Arc<Mutex<Vec<(String, Message)>>>, Arc<Mutex<Vec<String>>>);

impl Fake {
    fn sent(&self) -> Vec<(String, Message)> {
        self.0.lock().unwrap().clone()
    }
}

impl Messenger for Fake {
    async fn post_to_channel(&self, channel_id: &str, msg: &Message) -> anyhow::Result<()> {
        if self.1.lock().unwrap().iter().any(|c| c == channel_id) {
            anyhow::bail!("salon inaccessible");
        }
        self.0.lock().unwrap().push((channel_id.into(), msg.clone()));
        Ok(())
    }
    async fn send_dm(&self, user_id: &str, msg: &Message) -> anyhow::Result<()> {
        self.0.lock().unwrap().push((format!("dm:{user_id}"), msg.clone()));
        Ok(())
    }
}

struct World {
    db: PgPool,
    org: Uuid,
    division: Uuid,
    week: Uuid,
    team_a: Uuid,
    team_b: Uuid,
    cap_a: Uuid,
    cap_b: Uuid,
    m: Uuid,
}

/// Organisation configurée (salon staff 900, rôle staff 800), division avec `#résultats` 700, match `status` entre « @everyone » et B.
async fn world(db: PgPool, name_a: &str, status: &str) -> World {
    let org: Uuid = sqlx::query_scalar("insert into organizations (discord_guild_id, name, staff_channel_id, staff_role_id) values ('1', 'Org', '900', '800') returning id")
        .fetch_one(&db)
        .await
        .unwrap();
    let league: Uuid = sqlx::query_scalar("insert into leagues (organization_id, name) values ($1, 'L') returning id")
        .bind(org)
        .fetch_one(&db)
        .await
        .unwrap();
    let season: Uuid = sqlx::query_scalar(
        "insert into seasons (organization_id, league_id, name, status, first_monday) values ($1, $2, 'S1', 'running', '2027-01-04') returning id",
    )
    .bind(org)
    .bind(league)
    .fetch_one(&db)
    .await
    .unwrap();
    let division: Uuid = sqlx::query_scalar(
        "insert into divisions (organization_id, season_id, rank, name, results_channel_id) values ($1, $2, 1, 'D1', '700') returning id",
    )
    .bind(org)
    .bind(season)
    .fetch_one(&db)
    .await
    .unwrap();
    let week: Uuid = sqlx::query_scalar(
        "insert into weeks (organization_id, division_id, index, starts_at, ends_at) values ($1, $2, 3, '2027-01-18T00:00:00Z', '2027-01-24T23:59:59Z') returning id",
    )
    .bind(org)
    .bind(division)
    .fetch_one(&db)
    .await
    .unwrap();
    let team = |name: &str, discord: &str| {
        let (db, name, discord) = (db.clone(), name.to_string(), discord.to_string());
        async move {
            let t: Uuid = sqlx::query_scalar("insert into teams (organization_id, name) values ($1, $2) returning id")
                .bind(org)
                .bind(&name)
                .fetch_one(&db)
                .await
                .unwrap();
            let st: Uuid = sqlx::query_scalar("insert into season_teams (organization_id, season_id, team_id, division_id) values ($1, $2, $3, $4) returning id")
                .bind(org).bind(season).bind(t).bind(division).fetch_one(&db).await.unwrap();
            let u: Uuid = sqlx::query_scalar("insert into users (discord_id, discord_username) values ($1, $2) returning id")
                .bind(&discord)
                .bind(format!("cap-{name}"))
                .fetch_one(&db)
                .await
                .unwrap();
            sqlx::query("insert into roster_entries (organization_id, season_id, season_team_id, user_id, is_captain, joined_at) values ($1, $2, $3, $4, true, '2020-01-01T00:00:00Z')")
                .bind(org).bind(season).bind(st).bind(u).execute(&db).await.unwrap();
            (st, u)
        }
    };
    let (team_a, cap_a) = team(name_a, "1001").await;
    let (team_b, cap_b) = team("Les Calamars", "1002").await;
    let m: Uuid = sqlx::query_scalar(
        "insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id, status, scheduled_at, reported_by, validation_deadline)
         values ($1, $2, $3, $3, $4, $5, $6::match_status, '2027-01-20T20:00:00Z', $7, '2027-01-21T20:00:00Z') returning id",
    )
    .bind(org).bind(division).bind(week).bind(team_a).bind(team_b).bind(status).bind(cap_a)
    .fetch_one(&db).await.unwrap();
    for (n, w) in "AABAA".chars().enumerate() {
        sqlx::query("insert into games (organization_id, match_id, number, mode, stage, winner) values ($1, $2, $3, 'SZ', 'scorch-gorge', $4)")
            .bind(org).bind(m).bind(n as i32 + 1).bind(w.to_string()).execute(&db).await.unwrap();
    }
    World { db, org, division, week, team_a, team_b, cap_a, cap_b, m }
}

/// Traite la file avec les six gestionnaires branchés sur un Discord factice.
async fn drain(db: &PgPool) -> Fake {
    let fake = Fake::default();
    drain_with(db, &fake).await;
    fake
}

async fn drain_with(db: &PgPool, fake: &Fake) {
    let mut handlers = Registry::new();
    register(&mut handlers, Arc::new(Env { db: db.clone(), discord: fake.clone(), site_url: "https://ligue.test".into() }));
    let (_tx, stop) = watch::channel(false);
    process_batch(db, &handlers, &stop).await.unwrap();
}

fn at(s: &str) -> Timestamp {
    s.parse().unwrap()
}

async fn pending(db: &PgPool) -> i64 {
    sqlx::query_scalar("select count(*) from bot_events where processed_at is null and failed_at is null")
        .fetch_one(db)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn confirmation_annonce_le_resultat_dans_le_salon_resultats(db: PgPool) {
    let w = world(db, "Les Pieuvres", "awaiting_validation").await;
    confirm_score(&w.db, w.m, w.cap_b, at("2027-01-20T22:00:00Z")).await.unwrap();
    let sent = drain(&w.db).await.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].0, "700");
    let c = &sent[0].1.content;
    assert!(c.contains("**Les Pieuvres** 4 – 1 **Les Calamars**"), "{c}");
    assert!(c.contains("semaine 3") && c.contains(&format!("https://ligue.test/matchs/{}", w.m)), "{c}");
    assert!(!c.contains("corrigé"));
    assert!(sent[0].1.users.is_empty() && sent[0].1.roles.is_empty());
    assert_eq!(pending(&w.db).await, 0);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn la_validation_automatique_du_service_produit_l_annonce(db: PgPool) {
    let w = world(db, "Les Pieuvres", "awaiting_validation").await;
    assert_eq!(auto_validate_scores(&w.db, at("2027-01-21T20:00:01Z")).await.unwrap(), [w.m]);
    // Un second passage ne revalide rien et n'enfile rien de plus.
    assert!(auto_validate_scores(&w.db, at("2027-01-21T20:05:00Z")).await.unwrap().is_empty());
    let sent = drain(&w.db).await.sent();
    assert_eq!(sent.len(), 1);
    assert!(sent[0].1.content.contains("4 – 1"));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn correction_et_forfait_du_staff(db: PgPool) {
    let w = world(db, "Les Pieuvres", "validated").await;
    let staff = w.cap_a;
    staff_set_result(&w.db, w.m, staff, Outcome::Forfeit(Side::B), None, at("2027-01-22T00:00:00Z")).await.unwrap();
    let sent = drain(&w.db).await.sent();
    let c = &sent[0].1.content;
    assert!(c.starts_with("Résultat corrigé : ") && c.contains("forfait de **Les Calamars**"), "{c}");

    // Premier résultat posé par le staff (match en décision staff) : pas « corrigé ».
    sqlx::query("update matches set status = 'staff_decision', forfeit_loser = null where id = $1")
        .bind(w.m)
        .execute(&w.db)
        .await
        .unwrap();
    staff_set_result(&w.db, w.m, staff, Outcome::Forfeit(Side::A), None, at("2027-01-22T01:00:00Z")).await.unwrap();
    let sent = drain(&w.db).await.sent();
    assert!(!sent[0].1.content.contains("corrigé") && sent[0].1.content.contains("forfait de **Les Pieuvres**"));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn nom_d_equipe_neutralise_et_aucune_mention(db: PgPool) {
    let w = world(db, "@everyone <@1> **gras**", "awaiting_validation").await;
    confirm_score(&w.db, w.m, w.cap_b, at("2027-01-20T22:00:00Z")).await.unwrap();
    let sent = drain(&w.db).await.sent();
    let msg = &sent[0].1;
    assert!(!msg.content.contains("@everyone") && !msg.content.contains("<@1>"), "{}", msg.content);
    assert!(msg.users.is_empty() && msg.roles.is_empty());
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn litige_notifie_le_staff_avec_le_motif(db: PgPool) {
    let w = world(db, "Les Pieuvres", "awaiting_validation").await;
    // Sans référent : mention du rôle staff.
    contest_score(&w.db, w.m, w.cap_b, "score faux @everyone", at("2027-01-20T22:00:00Z")).await.unwrap();
    let sent = drain(&w.db).await.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].0, "900");
    let msg = &sent[0].1;
    assert!(msg.content.starts_with("<@&800> Litige ouvert") && msg.content.contains("score faux"), "{}", msg.content);
    assert!(!msg.content.contains("@everyone"));
    assert_eq!(msg.roles, ["800"]);
    assert!(msg.users.is_empty());
    assert!(msg.content.contains(&format!("https://ligue.test/admin/a-traiter?division={}", w.division)));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn referents_de_la_division_a_la_place_du_role(db: PgPool) {
    let w = world(db, "Les Pieuvres", "awaiting_validation").await;
    let r: Uuid = sqlx::query_scalar("insert into users (discord_id, discord_username) values ('555', 'ref') returning id")
        .fetch_one(&w.db)
        .await
        .unwrap();
    sqlx::query("insert into division_staff (organization_id, division_id, user_id) values ($1, $2, $3)")
        .bind(w.org)
        .bind(w.division)
        .bind(r)
        .execute(&w.db)
        .await
        .unwrap();
    contest_score(&w.db, w.m, w.cap_b, "motif", at("2027-01-20T22:00:00Z")).await.unwrap();
    let msg = &drain(&w.db).await.sent()[0].1;
    assert!(msg.content.starts_with("<@555> "), "{}", msg.content);
    assert_eq!(msg.users, ["555"]);
    assert!(msg.roles.is_empty());
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn sans_salon_staff_l_evenement_echoue_avec_un_message_clair(db: PgPool) {
    let w = world(db, "Les Pieuvres", "awaiting_validation").await;
    sqlx::query("update organizations set staff_channel_id = null").execute(&w.db).await.unwrap();
    contest_score(&w.db, w.m, w.cap_b, "motif", at("2027-01-20T22:00:00Z")).await.unwrap();
    let fake = drain(&w.db).await;
    assert!(fake.sent().is_empty());
    let (attempts, err): (i32, String) =
        sqlx::query_as("select attempts, last_error from bot_events where kind = 'dispute.opened'")
            .fetch_one(&w.db)
            .await
            .unwrap();
    assert_eq!(attempts, 1);
    assert!(err.contains("salon staff non configuré"), "{err}");
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn mouvement_report_et_decision_staff_notifient_le_staff(db: PgPool) {
    let w = world(db, "Les Pieuvres", "scheduled").await;
    let player: Uuid =
        sqlx::query_scalar("insert into users (discord_id, discord_username) values ('3001', 'Joueur') returning id")
            .fetch_one(&w.db)
            .await
            .unwrap();
    let season: Uuid =
        sqlx::query_scalar("select season_id from season_teams where id = $1").bind(w.team_a).fetch_one(&w.db).await.unwrap();
    let mv: Uuid = sqlx::query_scalar(
        "insert into roster_moves (organization_id, season_id, kind, user_id, from_season_team_id, to_season_team_id, status)
         values ($1, $2, 'transfer', $3, $4, $5, 'pending_staff') returning id",
    )
    .bind(w.org)
    .bind(season)
    .bind(player)
    .bind(w.team_a)
    .bind(w.team_b)
    .fetch_one(&w.db)
    .await
    .unwrap();
    let pp: Uuid = sqlx::query_scalar("insert into postponements (organization_id, match_id, season_team_id, status) values ($1, $2, $3, 'pending_staff') returning id")
        .bind(w.org).bind(w.m).bind(w.team_b).fetch_one(&w.db).await.unwrap();
    let mut conn = w.db.acquire().await.unwrap();
    enqueue_bot_event(&mut conn, w.org, "move.pending_staff", &json!({ "move_id": mv })).await.unwrap();
    enqueue_bot_event(&mut conn, w.org, "postponement.pending_staff", &json!({ "postponement_id": pp })).await.unwrap();
    enqueue_bot_event(&mut conn, w.org, "match.staff_decision", &json!({ "match_id": w.m, "reason": "scheduled_not_played" }))
        .await
        .unwrap();
    drop(conn);
    let sent = drain(&w.db).await.sent();
    assert_eq!(sent.len(), 3);
    assert!(sent.iter().all(|s| s.0 == "900" && s.1.roles == ["800"]));
    assert!(
        sent[0].1.content.contains("Mouvement à valider")
            && sent[0].1.content.contains("transfert de **Les Pieuvres** vers **Les Calamars**")
    );
    assert!(sent[1].1.content.contains("Report à valider") && sent[1].1.content.contains("**Les Calamars** demande"));
    assert!(
        sent[2].1.content.contains("Décision du staff requise") && sent[2].1.content.contains("match planifié mais non joué")
    );
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn transfert_valide_previent_l_equipe_quittee(db: PgPool) {
    let w = world(db, "Les Pieuvres", "scheduled").await;
    let player: Uuid =
        sqlx::query_scalar("insert into users (discord_id, discord_username) values ('3001', 'Joueur') returning id")
            .fetch_one(&w.db)
            .await
            .unwrap();
    let season: Uuid =
        sqlx::query_scalar("select season_id from season_teams where id = $1").bind(w.team_a).fetch_one(&w.db).await.unwrap();
    let mv: Uuid = sqlx::query_scalar(
        "insert into roster_moves (organization_id, season_id, kind, user_id, from_season_team_id, to_season_team_id, status)
         values ($1, $2, 'transfer', $3, $4, $5, 'approved') returning id",
    )
    .bind(w.org)
    .bind(season)
    .bind(player)
    .bind(w.team_a)
    .bind(w.team_b)
    .fetch_one(&w.db)
    .await
    .unwrap();
    let ev = json!({ "move_id": mv });
    // Sans fil : message privé au capitaine de l'équipe quittée.
    enqueue_bot_event(&mut w.db.acquire().await.unwrap(), w.org, "move.approved", &ev).await.unwrap();
    let sent = drain(&w.db).await.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].0, "dm:1001");
    assert!(sent[0].1.content.contains("**Joueur** a quitté **Les Pieuvres** pour **Les Calamars**"), "{}", sent[0].1.content);
    // Avec un fil de match : message dans le fil le plus récent.
    sqlx::query("update matches set discord_thread_id = '4242' where id = $1").bind(w.m).execute(&w.db).await.unwrap();
    enqueue_bot_event(&mut w.db.acquire().await.unwrap(), w.org, "move.approved", &ev).await.unwrap();
    let sent = drain(&w.db).await.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].0, "4242");
    let _ = (w.week, w.cap_a);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn fil_inaccessible_repli_en_message_prive(db: PgPool) {
    let w = world(db, "Les Pieuvres", "scheduled").await;
    let player: Uuid =
        sqlx::query_scalar("insert into users (discord_id, discord_username) values ('3001', 'Joueur') returning id")
            .fetch_one(&w.db)
            .await
            .unwrap();
    let season: Uuid =
        sqlx::query_scalar("select season_id from season_teams where id = $1").bind(w.team_a).fetch_one(&w.db).await.unwrap();
    let mv: Uuid = sqlx::query_scalar(
        "insert into roster_moves (organization_id, season_id, kind, user_id, from_season_team_id, to_season_team_id, status)
         values ($1, $2, 'transfer', $3, $4, $5, 'approved') returning id",
    )
    .bind(w.org)
    .bind(season)
    .bind(player)
    .bind(w.team_a)
    .bind(w.team_b)
    .fetch_one(&w.db)
    .await
    .unwrap();
    sqlx::query("update matches set discord_thread_id = '4242' where id = $1").bind(w.m).execute(&w.db).await.unwrap();
    enqueue_bot_event(&mut w.db.acquire().await.unwrap(), w.org, "move.approved", &json!({ "move_id": mv })).await.unwrap();
    let fake = Fake::default();
    fake.1.lock().unwrap().push("4242".into());
    drain_with(&w.db, &fake).await;
    let sent = fake.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].0, "dm:1001");
    assert_eq!(pending(&w.db).await, 0);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn egalite_persistante_notifie_le_staff_avec_le_lien_de_cloture(db: PgPool) {
    let w = world(db, "@everyone Pieuvres", "validated").await;
    let season: Uuid =
        sqlx::query_scalar("select season_id from divisions where id = $1").bind(w.division).fetch_one(&w.db).await.unwrap();
    let mut conn = w.db.acquire().await.unwrap();
    let payload = json!({ "season_id": season, "division_id": w.division, "team_ids": [w.team_a, w.team_b] });
    enqueue_bot_event(&mut conn, w.org, "season.tie_detected", &payload).await.unwrap();
    drop(conn);
    let sent = drain(&w.db).await.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].0, "900");
    let c = &sent[0].1.content;
    assert!(c.starts_with("<@&800> Égalité persistante en **D1** : "), "{c}");
    assert!(c.contains("**Les Calamars**") && c.contains("Départage à créer."), "{c}");
    assert!(!c.contains("@everyone"), "{c}");
    assert!(c.ends_with(&format!("https://ligue.test/admin/saisons/{season}/cloture")), "{c}");
    assert_eq!(sent[0].1.roles, ["800"]);
    assert_eq!(pending(&w.db).await, 0);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn egalite_sans_equipe_lisible_ne_poste_rien(db: PgPool) {
    let w = world(db, "Les Pieuvres", "validated").await;
    let mut conn = w.db.acquire().await.unwrap();
    let payload = json!({ "season_id": Uuid::nil(), "division_id": w.division, "team_ids": ["pas-un-uuid", Uuid::new_v4()] });
    enqueue_bot_event(&mut conn, w.org, "season.tie_detected", &payload).await.unwrap();
    drop(conn);
    assert!(drain(&w.db).await.sent().is_empty());
    assert_eq!(pending(&w.db).await, 0, "traité sans échec");
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn brouillon_de_pre_saison_annonce_au_staff_seulement(db: PgPool) {
    let w = world(db, "Les Pieuvres", "validated").await;
    let season = Uuid::new_v4();
    let long: Vec<String> = (0..200).map(|i| format!("revanche d'un match libre : @everyone {i}")).collect();
    for (matches, warnings) in [(3, json!([])), (0, json!(["aucun appariement"])), (3, json!(long))] {
        let payload = json!({ "season_id": season, "week": 2, "matches": matches, "warnings": warnings });
        enqueue(&w, "preseason.draft_ready", payload).await;
    }
    let sent = drain(&w.db).await.sent();
    assert_eq!(sent.iter().map(|m| m.0.as_str()).collect::<Vec<_>>(), ["900"; 3], "salon staff");
    let text = |i: usize| sent[i].1.content.as_str();
    assert!(text(0).starts_with("<@&800> Pré-saison, semaine 2 : brouillon de 3 match(s)"), "{}", text(0));
    assert!(text(0).ends_with(&format!("https://ligue.test/admin/saisons/{season}/pre-saison")), "{}", text(0));
    assert!(text(1).contains("aucun match proposé") && text(1).contains("- aucun appariement"), "{}", text(1));
    assert!(text(2).chars().count() < 2000 && text(2).contains("autre(s) avertissement(s)"), "{}", text(2));
    assert!(!text(2).contains("@everyone"), "{}", text(2));

    let payload = json!({ "season_id": season, "week": 2, "matches": 0, "warnings": ["score invalide"], "retry": true });
    enqueue(&w, "preseason.draft_ready", payload).await;
    let sent = drain(&w.db).await.sent();
    let c = &sent[0].1.content;
    assert!(c.contains("automatiquement une fois le problème corrigé") && c.contains("- score invalide"), "{c}");
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn matchs_non_joues_de_pre_saison_en_un_message_au_staff(db: PgPool) {
    let w = world(db, "@everyone", "not_played").await;
    sqlx::query("update weeks set kind = 'preseason'").execute(&w.db).await.unwrap();
    sqlx::query("update matches set kind = 'preseason'").execute(&w.db).await.unwrap();
    let free: Uuid = sqlx::query_scalar(
        "insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id, kind, status, preseason_origin)
         select organization_id, division_id, week_id, week_id, team_b_id, team_a_id, kind, status, 'free' from matches returning id",
    )
    .fetch_one(&w.db)
    .await
    .unwrap();
    let season = Uuid::new_v4();
    let payload = json!({ "season_id": season, "match_ids": [free, w.m] });
    enqueue(&w, "preseason.matches_not_played", payload.clone()).await;
    let sent = drain(&w.db).await.sent();
    assert_eq!(sent.len(), 1);
    let (channel, c) = (&sent[0].0, &sent[0].1.content);
    assert_eq!(channel, "900", "salon staff");
    assert!(c.starts_with("<@&800> Pré-saison : 2 match(s) non joué(s) à l'échéance"), "{c}");
    let (proposed, libre) = (c.find("(semaine 3)").unwrap(), c.find("(match libre)").unwrap());
    assert!(proposed < libre && !c.contains("@everyone"), "{c}");
    assert!(c.ends_with(&format!("https://ligue.test/admin/saisons/{season}/pre-saison")), "{c}");

    // Traités par le staff entre-temps : plus rien à dire.
    sqlx::query("update matches set status = 'validated'").execute(&w.db).await.unwrap();
    enqueue(&w, "preseason.matches_not_played", payload).await;
    assert!(drain(&w.db).await.sent().is_empty());
    assert_eq!(pending(&w.db).await, 0, "traité sans échec");
}

async fn enqueue(w: &World, kind: &str, payload: serde_json::Value) {
    enqueue_bot_event(&mut w.db.acquire().await.unwrap(), w.org, kind, &payload).await.unwrap();
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn import_divergent_capitaines_dans_le_fil_puis_staff(db: PgPool) {
    let w = world(db, "@everyone Pieuvres", "validated").await;
    sqlx::query("update matches set discord_thread_id = '600' where id = $1").bind(w.m).execute(&w.db).await.unwrap();
    enqueue(&w, "match.import_divergent", json!({ "match_id": w.m, "manual": { "a": 1, "b": 4 } })).await;
    let sent = drain(&w.db).await.sent();
    assert_eq!(sent.iter().map(|s| s.0.as_str()).collect::<Vec<_>>(), ["900", "600"]);
    let (staff, thread) = (&sent[0].1, &sent[1].1);
    assert!(
        thread.content.starts_with("<@1001> <@1002> Score importé de SplatNet différent du score saisi (1 – 4)"),
        "{}",
        thread.content
    );
    assert!(thread.content.contains("4 – 1 **Les Calamars**") && !thread.content.contains("@everyone"), "{}", thread.content);
    assert_eq!((thread.users.clone(), thread.roles.clone()), (vec!["1001".to_string(), "1002".to_string()], vec![]));
    assert!(staff.content.starts_with("<@&800> Score importé") && staff.content.contains(&format!("/matchs/{}", w.m)));
    assert_eq!(staff.roles, ["800"]);
    assert_eq!(pending(&w.db).await, 0);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn import_divergent_sans_fil_en_message_prive(db: PgPool) {
    let w = world(db, "Les Pieuvres", "validated").await;
    enqueue(&w, "match.import_divergent", json!({ "match_id": w.m, "manual": { "a": 1, "b": 4 } })).await;
    let sent = drain(&w.db).await.sent();
    assert_eq!(sent.iter().map(|s| s.0.as_str()).collect::<Vec<_>>(), ["900", "dm:1001", "dm:1002"]);
    assert!(sent[1].1.content.starts_with("Score importé") && sent[1].1.users.is_empty());
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn equipe_sans_joueur_lie_capitaine_et_staff(db: PgPool) {
    let w = world(db, "@here <#1> Pieuvres", "scheduled").await;
    enqueue(&w, "team.no_nintendo_link", json!({ "season_team_id": w.team_a })).await;
    let sent = drain(&w.db).await.sent();
    assert_eq!(sent.iter().map(|s| s.0.as_str()).collect::<Vec<_>>(), ["900", "dm:1001"]);
    let (staff, dm) = (&sent[0].1, &sent[1].1);
    assert!(dm.content.starts_with("Plus aucun joueur de **") && dm.content.contains("Pieuvres** n'a lié"), "{}", dm.content);
    assert!(!dm.content.contains("@here") && !dm.content.contains("<#"), "{}", dm.content);
    assert!(dm.users.is_empty() && dm.roles.is_empty());
    assert!(staff.content.starts_with("<@&800> Plus aucun joueur de") && !staff.content.contains("@here"), "{}", staff.content);

    // Un joueur s'est lié depuis : plus rien à signaler.
    sqlx::query("insert into nintendo_links (user_id, session_token) values ($1, 'x')")
        .bind(w.cap_a)
        .execute(&w.db)
        .await
        .unwrap();
    enqueue(&w, "team.no_nintendo_link", json!({ "season_team_id": w.team_a })).await;
    assert!(drain(&w.db).await.sent().is_empty());
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn envoi_staff_en_echec_capitaines_non_prevenus(db: PgPool) {
    let w = world(db, "Les Pieuvres", "validated").await;
    sqlx::query("update matches set discord_thread_id = '600' where id = $1").bind(w.m).execute(&w.db).await.unwrap();
    enqueue(&w, "match.import_divergent", json!({ "match_id": w.m, "manual": { "a": 1, "b": 4 } })).await;
    enqueue(&w, "team.no_nintendo_link", json!({ "season_team_id": w.team_a })).await;
    // Salon staff en échec : les événements seront rejoués, les capitaines ne reçoivent rien d'ici là.
    let fake = Fake::default();
    fake.1.lock().unwrap().push("900".into());
    drain_with(&w.db, &fake).await;
    assert!(fake.sent().is_empty());
    let failed: i64 = sqlx::query_scalar("select count(*) from bot_events where attempts = 1 and processed_at is null")
        .fetch_one(&w.db)
        .await
        .unwrap();
    assert_eq!(failed, 2);
}
