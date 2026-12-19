mod common;

use common::{Seed, at};
use splat_core::roster::MoveError;
use splat_db::moves::*;
use splat_db::{Error, RosterMoveKind, RosterMoveStatus};
use sqlx::PgPool;
use uuid::Uuid;

/// Saison en cours (semaine 1 le 2027-01-04), `now` après son début.
const NOW: &str = "2027-01-06T10:00:00Z";

async fn running(s: &Seed) -> Uuid {
    s.season("S1", "running", "2027-01-04").await
}

async fn free_agent(s: &Seed, name: &str) -> Uuid {
    s.user(name).await
}

async fn active(s: &Seed, season_team: Uuid) -> i64 {
    sqlx::query_scalar("select count(*) from roster_entries where season_team_id = $1 and left_at is null")
        .bind(season_team)
        .fetch_one(&s.db)
        .await
        .unwrap()
}

/// Demande, acceptation par le joueur, validation staff.
async fn full_add(s: &Seed, to: Uuid, cap: Uuid, user: Uuid, staff: Uuid) -> Uuid {
    let now = at(NOW);
    let id = request_join(&s.db, to, user, cap, now).await.unwrap();
    respond_to_move(&s.db, id, user, true, now).await.unwrap();
    decide_move(&s.db, id, staff, true, now).await.unwrap();
    id
}

#[sqlx::test]
async fn ajout_complet_et_quota(db: PgPool) {
    let s = Seed::new(db).await;
    let season = running(&s).await;
    let d1 = s.division(season, 1).await;
    let (team, players) = s.team_with_players(season, "A", Some(d1), 5).await;
    let staff = s.user("staff").await;
    let now = at(NOW);

    let u1 = free_agent(&s, "u1").await;
    assert!(matches!(request_join(&s.db, team, u1, u1, now).await, Err(Error::NotCaptain)));
    let id = request_join(&s.db, team, u1, players[0], now).await.unwrap();
    assert_eq!(moves_for_player(&s.db, u1).await.unwrap().len(), 1);
    assert!(matches!(request_join(&s.db, team, u1, players[0], now).await, Err(Error::MovePending)));
    assert!(matches!(respond_to_move(&s.db, id, players[0], true, now).await, Err(Error::NotMovePlayer)));
    assert!(matches!(decide_move(&s.db, id, staff, true, now).await, Err(Error::InvalidTransition(_))));
    assert!(s.events().await.is_empty());
    respond_to_move(&s.db, id, u1, true, now).await.unwrap();
    assert_eq!(s.events().await, [("move.pending_staff".to_string(), serde_json::json!({ "move_id": id }))]);
    assert!(moves_for_player(&s.db, u1).await.unwrap().is_empty());
    let pending = pending_moves(&s.db, s.org, Some(d1)).await.unwrap();
    assert_eq!((pending.len(), pending[0].kind, pending[0].to_division.as_deref()), (1, RosterMoveKind::Add, Some("D1")));
    assert!(pending_moves(&s.db, s.org, Some(Uuid::nil())).await.unwrap().is_empty());
    assert_eq!(decide_move(&s.db, id, staff, true, now).await.unwrap().to, Some(team));
    assert_eq!(active(&s, team).await, 6);

    let u2 = free_agent(&s, "u2").await;
    full_add(&s, team, players[0], u2, staff).await;
    let q = moves_for_team(&s.db, team).await.unwrap();
    assert_eq!((q.adds_used, q.adds_left, q.transfers_left, q.moves.len()), (2, 0, 2, 2));
    let u3 = free_agent(&s, "u3").await;
    assert!(matches!(request_join(&s.db, team, u3, players[0], now).await, Err(Error::RosterRule(MoveError::AddQuota))));
}

#[sqlx::test]
async fn roster_plein_et_refus_du_joueur(db: PgPool) {
    let s = Seed::new(db).await;
    let season = running(&s).await;
    let d1 = s.division(season, 1).await;
    let (full, p) = s.team_with_players(season, "A", Some(d1), 8).await;
    let (team, q) = s.team_with_players(season, "B", Some(d1), 5).await;
    let u = free_agent(&s, "u").await;
    let now = at(NOW);
    assert!(matches!(request_join(&s.db, full, u, p[0], now).await, Err(Error::RosterRule(MoveError::RosterFull))));
    let id = request_join(&s.db, team, u, q[0], now).await.unwrap();
    respond_to_move(&s.db, id, u, false, now).await.unwrap();
    let status: RosterMoveStatus =
        sqlx::query_scalar("select status from roster_moves where id = $1").bind(id).fetch_one(&s.db).await.unwrap();
    assert_eq!(status, RosterMoveStatus::Rejected);
    // Plus de mouvement en attente : nouvelle demande possible.
    request_join(&s.db, team, u, q[0], now).await.unwrap();
}

#[sqlx::test]
async fn transfert_et_regle_de_division(db: PgPool) {
    let s = Seed::new(db).await;
    let season = running(&s).await;
    let (d2, d3, d4) = (s.division(season, 2).await, s.division(season, 3).await, s.division(season, 4).await);
    let (a, pa) = s.team_with_players(season, "A", Some(d2), 5).await;
    let (b, pb) = s.team_with_players(season, "B", Some(d3), 5).await;
    let (c, pc) = s.team_with_players(season, "C", Some(d4), 5).await;
    let staff = s.user("staff").await;
    let now = at(NOW);
    // D2 -> D4 refusé.
    assert!(matches!(
        request_join(&s.db, c, pa[1], pc[0], now).await,
        Err(Error::RosterRule(MoveError::DivisionRule { from: 2 }))
    ));
    // D2 -> D3 permis, quota du transfert consommé par B ; A notifiée.
    let id = request_join(&s.db, b, pa[1], pb[0], now).await.unwrap();
    respond_to_move(&s.db, id, pa[1], true, now).await.unwrap();
    assert_eq!(
        decide_move(&s.db, id, staff, true, now).await.unwrap(),
        MoveDecision { from: Some(a), to: Some(b), unlinked_team: None }
    );
    let kinds: Vec<_> = s.events().await.into_iter().map(|e| e.0).collect();
    assert_eq!(kinds, ["move.pending_staff", "move.approved"]);
    assert_eq!((active(&s, a).await, active(&s, b).await), (4, 6));
    let q = moves_for_team(&s.db, b).await.unwrap();
    assert_eq!((q.transfers_in_used, q.adds_used, q.transfers_left), (1, 0, 1));
    let captain: bool = sqlx::query_scalar("select is_captain from roster_entries where user_id = $1 and left_at is null")
        .bind(pa[1])
        .fetch_one(&s.db)
        .await
        .unwrap();
    assert!(!captain);
}

#[sqlx::test]
async fn quota_epuise_entre_demande_et_decision(db: PgPool) {
    let s = Seed::new(db).await;
    let season = running(&s).await;
    let d1 = s.division(season, 1).await;
    let (team, p) = s.team_with_players(season, "A", Some(d1), 4).await;
    let staff = s.user("staff").await;
    let now = at(NOW);
    let users: Vec<Uuid> = vec![free_agent(&s, "u1").await, free_agent(&s, "u2").await, free_agent(&s, "u3").await];
    let mut ids = vec![];
    for u in &users {
        let id = request_join(&s.db, team, *u, p[0], now).await.unwrap();
        respond_to_move(&s.db, id, *u, true, now).await.unwrap();
        ids.push(id);
    }
    decide_move(&s.db, ids[0], staff, true, now).await.unwrap();
    decide_move(&s.db, ids[1], staff, true, now).await.unwrap();
    assert!(matches!(decide_move(&s.db, ids[2], staff, true, now).await, Err(Error::RosterRule(MoveError::AddQuota))));
    // Le staff peut toujours refuser.
    decide_move(&s.db, ids[2], staff, false, now).await.unwrap();
    assert_eq!(active(&s, team).await, 6);
}

#[sqlx::test]
async fn departs(db: PgPool) {
    let s = Seed::new(db).await;
    let season = running(&s).await;
    let d1 = s.division(season, 1).await;
    let (team, p) = s.team_with_players(season, "A", Some(d1), 4).await;
    let staff = s.user("staff").await;
    let now = at(NOW);
    // Sous le minimum : refusé pour le membre, validé par le staff.
    assert!(matches!(request_leave(&s.db, team, p[3], p[3], now).await, Err(Error::RosterRule(MoveError::RosterMin))));
    let (team5, q) = s.team_with_players(season, "B", Some(d1), 5).await;
    assert!(matches!(request_leave(&s.db, team5, q[1], p[0], now).await, Err(Error::NotCaptain)));
    let id = request_leave(&s.db, team5, q[1], q[0], now).await.unwrap();
    assert!(matches!(request_leave(&s.db, team5, q[1], q[1], now).await, Err(Error::MovePending)));
    assert_eq!(s.events().await.last().unwrap().0, "move.pending_staff", "un départ attend le staff");
    assert_eq!(
        decide_move(&s.db, id, staff, true, now).await.unwrap(),
        MoveDecision { from: Some(team5), to: None, unlinked_team: None }
    );
    assert_eq!(s.events().await.len(), 1, "seul un transfert prévient l'équipe quittée");
    assert_eq!(active(&s, team5).await, 4);
    // Le staff valide un départ qui passe sous le minimum.
    let id = request_leave(&s.db, team5, q[2], q[2], now).await;
    assert!(matches!(id, Err(Error::RosterRule(MoveError::RosterMin))));
    sqlx::query(
        "insert into roster_moves (organization_id, season_id, kind, user_id, from_season_team_id, status)
                 values ($1, $2, 'leave', $3, $4, 'pending_staff')",
    )
    .bind(s.org)
    .bind(season)
    .bind(q[2])
    .bind(team5)
    .execute(&s.db)
    .await
    .unwrap();
    let id: Uuid =
        sqlx::query_scalar("select id from roster_moves where user_id = $1").bind(q[2]).fetch_one(&s.db).await.unwrap();
    decide_move(&s.db, id, staff, true, now).await.unwrap();
    assert_eq!(active(&s, team5).await, 3);
    let (decided_by, kind): (Option<Uuid>, RosterMoveKind) =
        sqlx::query_as("select decided_by, kind from roster_moves where id = $1").bind(id).fetch_one(&s.db).await.unwrap();
    assert_eq!((decided_by, kind), (Some(staff), RosterMoveKind::Leave));
}

#[sqlx::test]
async fn refuse_avant_la_semaine_1(db: PgPool) {
    let s = Seed::new(db).await;
    let season = running(&s).await;
    let d1 = s.division(season, 1).await;
    let (team, p) = s.team_with_players(season, "A", Some(d1), 5).await;
    let u = free_agent(&s, "u").await;
    let before = at("2027-01-03T10:00:00Z");
    assert!(matches!(request_join(&s.db, team, u, p[0], before).await, Err(Error::NotInSeason)));
    assert!(matches!(request_leave(&s.db, team, p[1], p[1], before).await, Err(Error::NotInSeason)));
    let id = request_join(&s.db, team, u, p[0], at(NOW)).await.unwrap();
    assert!(matches!(respond_to_move(&s.db, id, u, true, before).await, Err(Error::NotInSeason)));
}

#[sqlx::test]
async fn approbations_concurrentes_roster_plein(db: PgPool) {
    let s = Seed::new(db).await;
    let season = running(&s).await;
    let d1 = s.division(season, 1).await;
    let (team, p) = s.team_with_players(season, "A", Some(d1), 7).await;
    let staff = s.user("staff").await;
    let now = at(NOW);
    let mut ids = vec![];
    for name in ["u1", "u2"] {
        let u = free_agent(&s, name).await;
        let id = request_join(&s.db, team, u, p[0], now).await.unwrap();
        respond_to_move(&s.db, id, u, true, now).await.unwrap();
        ids.push(id);
    }
    let (r1, r2) = tokio::join!(decide_move(&s.db, ids[0], staff, true, now), decide_move(&s.db, ids[1], staff, true, now));
    assert_eq!([r1.is_ok(), r2.is_ok()].iter().filter(|b| **b).count(), 1);
    assert!([r1, r2].iter().any(|r| matches!(r, Err(Error::RosterRule(MoveError::RosterFull)))));
    assert_eq!(active(&s, team).await, 8);
}

#[sqlx::test]
async fn recherche_par_nom_discord_ou_pseudo(db: PgPool) {
    let s = Seed::new(db).await;
    let ink = s.user("inkling").await;
    let octo = s.user_without_name("octo_50%").await;
    let now = at(NOW);
    let ids = |q: &'static str| {
        let db = s.db.clone();
        async move {
            splat_db::players::search_players(&db, q, now, 10).await.unwrap().into_iter().map(|h| h.user_id).collect::<Vec<_>>()
        }
    };
    assert_eq!(ids("INK").await, [ink]);
    assert_eq!(ids("inkling#0001").await, [ink], "pseudo en jeu");
    assert_eq!(ids("50%").await, [octo], "joker échappé");
    assert!(ids("  ").await.is_empty());
}

#[sqlx::test]
async fn depart_du_dernier_joueur_lie(db: PgPool) {
    let s = Seed::new(db).await;
    let season = running(&s).await;
    let d1 = s.division(season, 1).await;
    let (team, p) = s.team_with_players(season, "A", Some(d1), 7).await;
    let staff = s.user("staff").await;
    let now = at(NOW);
    let key = [7u8; 32];
    sqlx::query("update organizations set import_required = true").execute(&s.db).await.unwrap();
    splat_db::nintendo::link_nintendo(&s.db, &key, p[1], "t1").await.unwrap();
    splat_db::nintendo::link_nintendo(&s.db, &key, p[2], "t2").await.unwrap();
    // Import obligatoire. Un joueur lié part, un autre reste : rien à signaler.
    let id = request_leave(&s.db, team, p[1], p[1], now).await.unwrap();
    assert_eq!(decide_move(&s.db, id, staff, true, now).await.unwrap().unlinked_team, None);
    // Un joueur non lié part : rien non plus.
    let id = request_leave(&s.db, team, p[3], p[3], now).await.unwrap();
    assert_eq!(decide_move(&s.db, id, staff, true, now).await.unwrap().unlinked_team, None);
    // Le dernier joueur lié part : l'équipe est signalée.
    let id = request_leave(&s.db, team, p[2], p[2], now).await.unwrap();
    assert_eq!(decide_move(&s.db, id, staff, true, now).await.unwrap().unlinked_team, Some(team));
    let alerts: Vec<_> = s.events().await.into_iter().filter(|(k, _)| k == "team.no_nintendo_link").collect();
    assert_eq!(alerts, [("team.no_nintendo_link".to_string(), serde_json::json!({ "season_team_id": team }))]);
}

#[sqlx::test]
async fn transfert_du_dernier_joueur_lie(db: PgPool) {
    let s = Seed::new(db).await;
    let season = running(&s).await;
    let (d2, d3) = (s.division(season, 2).await, s.division(season, 3).await);
    let (a, pa) = s.team_with_players(season, "A", Some(d2), 5).await;
    let (b, pb) = s.team_with_players(season, "B", Some(d3), 5).await;
    let staff = s.user("staff").await;
    let now = at(NOW);
    sqlx::query("update organizations set import_required = true").execute(&s.db).await.unwrap();
    splat_db::nintendo::link_nintendo(&s.db, &[7u8; 32], pa[1], "t").await.unwrap();
    // Le seul joueur lié de A part chez B : A est alertée, B gagne un joueur lié.
    let id = request_join(&s.db, b, pa[1], pb[0], now).await.unwrap();
    respond_to_move(&s.db, id, pa[1], true, now).await.unwrap();
    assert_eq!(
        decide_move(&s.db, id, staff, true, now).await.unwrap(),
        MoveDecision { from: Some(a), to: Some(b), unlinked_team: Some(a) }
    );
    let alerts: Vec<_> = s.events().await.into_iter().filter(|(k, _)| k == "team.no_nintendo_link").collect();
    assert_eq!(alerts, [("team.no_nintendo_link".to_string(), serde_json::json!({ "season_team_id": a }))]);
}
