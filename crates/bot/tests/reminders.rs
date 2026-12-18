use std::sync::{Arc, Mutex};

use jiff::Timestamp;
use splat_bot::jobs::reminders::{send_nudges, send_reminders};
use splat_bot::messages::{Message, Messenger};
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Clone, Default)]
struct Fake(Arc<Mutex<Vec<(String, Message)>>>);

impl Messenger for Fake {
    async fn post_to_channel(&self, channel_id: &str, msg: &Message) -> anyhow::Result<()> {
        self.0.lock().unwrap().push((channel_id.into(), msg.clone()));
        Ok(())
    }
    async fn send_dm(&self, _: &str, _: &Message) -> anyhow::Result<()> {
        Ok(())
    }
}

impl Fake {
    fn posts(&self) -> Vec<(String, Message)> {
        self.0.lock().unwrap().clone()
    }
}

fn at(s: &str) -> Timestamp {
    s.parse().unwrap()
}

/// Saison `running` (Europe/Paris), semaine 1 du lundi 4 janvier 2027 (minuit à Paris), rattrapage la semaine suivante ; un match avec le fil 900
/// entre « Les Pieuvres » (capitaine 11, joueur 12) et « Les Calamars » (capitaine 21, ancien capitaine 22 parti).
async fn world(db: &PgPool) -> Uuid {
    let org: Uuid = sqlx::query_scalar("insert into organizations (discord_guild_id, name) values ('1', 'Org') returning id")
        .fetch_one(db)
        .await
        .unwrap();
    let league: Uuid = sqlx::query_scalar("insert into leagues (organization_id, name) values ($1, 'L') returning id")
        .bind(org)
        .fetch_one(db)
        .await
        .unwrap();
    let season: Uuid = sqlx::query_scalar("insert into seasons (organization_id, league_id, name, status, first_monday) values ($1, $2, 'S1', 'running', '2027-01-04') returning id")
        .bind(org).bind(league).fetch_one(db).await.unwrap();
    let division: Uuid = sqlx::query_scalar(
        "insert into divisions (organization_id, season_id, rank, name) values ($1, $2, 1, 'D1') returning id",
    )
    .bind(org)
    .bind(season)
    .fetch_one(db)
    .await
    .unwrap();
    let week: Uuid = sqlx::query_scalar("insert into weeks (organization_id, division_id, index, starts_at, ends_at, kind) values ($1, $2, 1, '2027-01-03T23:00:00Z', '2027-01-10T22:59:59Z', 'regular') returning id")
        .bind(org).bind(division).fetch_one(db).await.unwrap();
    sqlx::query("insert into weeks (organization_id, division_id, index, starts_at, ends_at, kind) values ($1, $2, 2, '2027-01-10T23:00:00Z', '2027-01-17T22:59:59Z', 'catchup')")
        .bind(org).bind(division).execute(db).await.unwrap();
    let mut teams = [Uuid::nil(); 2];
    for (i, (name, players)) in [
        ("Les Pieuvres", [("11", true, false), ("12", false, false)]),
        ("Les Calamars", [("21", true, false), ("22", true, true)]),
    ]
    .into_iter()
    .enumerate()
    {
        let t: Uuid = sqlx::query_scalar("insert into teams (organization_id, name) values ($1, $2) returning id")
            .bind(org)
            .bind(name)
            .fetch_one(db)
            .await
            .unwrap();
        teams[i] = sqlx::query_scalar(
            "insert into season_teams (organization_id, season_id, team_id, division_id) values ($1, $2, $3, $4) returning id",
        )
        .bind(org)
        .bind(season)
        .bind(t)
        .bind(division)
        .fetch_one(db)
        .await
        .unwrap();
        for (discord_id, captain, left) in players {
            let u: Uuid = sqlx::query_scalar("insert into users (discord_id, discord_username) values ($1, $1) returning id")
                .bind(discord_id)
                .fetch_one(db)
                .await
                .unwrap();
            sqlx::query("insert into roster_entries (organization_id, season_id, season_team_id, user_id, is_captain, left_at) values ($1, $2, $3, $4, $5, case when $6 then now() end)")
                .bind(org).bind(season).bind(teams[i]).bind(u).bind(captain).bind(left).execute(db).await.unwrap();
        }
    }
    sqlx::query_scalar("insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id, discord_thread_id) values ($1, $2, $3, $3, $4, $5, '900') returning id")
        .bind(org).bind(division).bind(week).bind(teams[0]).bind(teams[1]).fetch_one(db).await.unwrap()
}

async fn nudge(db: &PgPool, fake: &Fake, now: &str) -> usize {
    send_nudges(db, fake, at(now)).await.unwrap()
}

async fn remind(db: &PgPool, fake: &Fake, now: &str) -> usize {
    send_reminders(db, fake, at(now)).await.unwrap()
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn relance_le_jeudi_une_seule_fois(db: PgPool) {
    let m = world(&db).await;
    let fake = Fake::default();
    assert_eq!(nudge(&db, &fake, "2027-01-06T22:59:59Z").await, 0, "mercredi 23:59:59 à Paris");
    assert_eq!(nudge(&db, &fake, "2027-01-06T23:00:00Z").await, 1, "jeudi 00:00 à Paris");
    assert_eq!(nudge(&db, &fake, "2027-01-07T12:00:00Z").await, 0, "déjà relancé");
    let posts = fake.posts();
    assert_eq!(posts.len(), 1);
    let (thread, msg) = &posts[0];
    assert_eq!(thread, "900");
    assert_eq!(
        msg.content,
        "<@11> <@21> Aucun créneau fixé : proposez-en un. Sans horaire avant dimanche soir, l'échéance de la semaine s'appliquera (report, forfait ou décision du staff)."
    );
    assert_eq!(msg.users, ["11", "21"], "capitaines actuels des deux équipes seulement");
    let sent: Option<Timestamp> =
        sqlx::query_scalar::<_, Option<splat_db::Ts>>("select nudge_sent_at from matches where id = $1")
            .bind(m)
            .fetch_one(&db)
            .await
            .unwrap()
            .map(|t| t.to_jiff());
    assert_eq!(sent, Some(at("2027-01-06T23:00:00Z")));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn pas_de_relance_pour_un_match_planifie_ou_sans_fil(db: PgPool) {
    let m = world(&db).await;
    let fake = Fake::default();
    sqlx::query("update matches set discord_thread_id = null where id = $1").bind(m).execute(&db).await.unwrap();
    assert_eq!(nudge(&db, &fake, "2027-01-07T12:00:00Z").await, 0, "sans fil : ignoré");
    sqlx::query("update matches set discord_thread_id = '900', status = 'scheduled', scheduled_at = '2027-01-09T20:00:00Z'")
        .execute(&db)
        .await
        .unwrap();
    assert_eq!(nudge(&db, &fake, "2027-01-07T12:00:00Z").await, 0, "planifié");
    assert!(fake.posts().is_empty());
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn rappel_une_heure_avant_une_seule_fois(db: PgPool) {
    let m = world(&db).await;
    sqlx::query("update matches set status = 'scheduled', scheduled_at = '2027-01-09T20:00:00Z' where id = $1")
        .bind(m)
        .execute(&db)
        .await
        .unwrap();
    let fake = Fake::default();
    assert_eq!(remind(&db, &fake, "2027-01-09T18:59:59Z").await, 0, "plus d'une heure avant");
    assert_eq!(remind(&db, &fake, "2027-01-09T19:00:00Z").await, 1, "H − 1 h");
    assert_eq!(remind(&db, &fake, "2027-01-09T19:30:00Z").await, 0, "déjà rappelé");
    let posts = fake.posts();
    assert_eq!(posts.len(), 1);
    let (thread, msg) = &posts[0];
    assert_eq!(thread, "900");
    assert_eq!(msg.content, "<@11> <@12> <@21> Rappel : votre match commence dans moins d'une heure (samedi 9 janvier à 21h00).");
    assert_eq!(msg.users, ["11", "12", "21"], "rosters actifs des deux équipes");
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn match_fixe_moins_d_une_heure_avant_rappele_aussitot_et_jamais_apres_l_heure(db: PgPool) {
    let m = world(&db).await;
    let fake = Fake::default();
    sqlx::query("update matches set status = 'scheduled', scheduled_at = '2027-01-09T20:00:00Z' where id = $1")
        .bind(m)
        .execute(&db)
        .await
        .unwrap();
    assert_eq!(remind(&db, &fake, "2027-01-09T20:00:00Z").await, 0, "heure passée");
    assert_eq!(remind(&db, &fake, "2027-01-09T19:50:00Z").await, 1, "fixé 10 min avant");
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn match_deplace_par_le_staff_rappele_de_nouveau(db: PgPool) {
    let m = world(&db).await;
    let fake = Fake::default();
    let staff = Uuid::new_v4();
    splat_db::slots::staff_set_schedule(&db, m, at("2027-01-09T20:00:00Z"), staff).await.unwrap();
    assert_eq!(remind(&db, &fake, "2027-01-09T19:30:00Z").await, 1);
    splat_db::slots::staff_set_schedule(&db, m, at("2027-01-09T20:00:00Z"), staff).await.unwrap();
    assert_eq!(remind(&db, &fake, "2027-01-09T19:31:00Z").await, 0, "même heure : pas de second rappel");
    splat_db::slots::staff_set_schedule(&db, m, at("2027-01-09T21:00:00Z"), staff).await.unwrap();
    assert_eq!(remind(&db, &fake, "2027-01-09T20:30:00Z").await, 1, "nouvelle heure : nouveau rappel");
    assert!(fake.posts()[1].1.content.contains("samedi 9 janvier à 22h00"), "{:?}", fake.posts()[1]);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn match_reporte_en_rattrapage_relance_de_nouveau(db: PgPool) {
    let m = world(&db).await;
    let fake = Fake::default();
    assert_eq!(nudge(&db, &fake, "2027-01-07T12:00:00Z").await, 1);
    assert!(splat_db::postponements::apply_deadline(&db, m, at("2027-01-10T23:00:00Z")).await.unwrap().is_some());
    assert_eq!(nudge(&db, &fake, "2027-01-13T22:59:59Z").await, 0, "mercredi du rattrapage");
    assert_eq!(nudge(&db, &fake, "2027-01-13T23:00:00Z").await, 1, "jeudi du rattrapage");
    assert_eq!(fake.posts()[1].0, "900", "même fil");
}
