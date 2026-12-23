//! Données de test : requêtes non vérifiées (les tests ne passent pas par le cache `.sqlx`).
#![allow(clippy::too_many_arguments)]
#![allow(dead_code)]

use jiff::Timestamp;
use sqlx::PgPool;
use uuid::Uuid;

pub fn at(s: &str) -> Timestamp {
    s.parse().unwrap()
}

pub struct Seed {
    pub db: PgPool,
    pub org: Uuid,
    pub league: Uuid,
}

impl Seed {
    pub async fn new(db: PgPool) -> Seed {
        Self::with_guild(db, "g1").await
    }

    pub async fn with_guild(db: PgPool, guild: &str) -> Seed {
        let org: Uuid = sqlx::query_scalar("insert into organizations (discord_guild_id, name) values ($1, 'Org') returning id")
            .bind(guild)
            .fetch_one(&db)
            .await
            .unwrap();
        let league: Uuid = sqlx::query_scalar("insert into leagues (organization_id, name) values ($1, 'L') returning id")
            .bind(org)
            .fetch_one(&db)
            .await
            .unwrap();
        Seed { db, org, league }
    }

    pub async fn season(&self, name: &str, status: &str, first_monday: &str) -> Uuid {
        sqlx::query_scalar(
            "insert into seasons (organization_id, league_id, name, status, first_monday)
             values ($1, $2, $3, $4::season_status, $5::date) returning id",
        )
        .bind(self.org)
        .bind(self.league)
        .bind(name)
        .bind(status)
        .bind(first_monday)
        .fetch_one(&self.db)
        .await
        .unwrap()
    }

    pub async fn set_status(&self, season: Uuid, status: &str) {
        sqlx::query("update seasons set status = $2::season_status where id = $1")
            .bind(season)
            .bind(status)
            .execute(&self.db)
            .await
            .unwrap();
    }

    pub async fn division(&self, season: Uuid, rank: i32) -> Uuid {
        sqlx::query_scalar("insert into divisions (organization_id, season_id, rank, name) values ($1, $2, $3, $4) returning id")
            .bind(self.org)
            .bind(season)
            .bind(rank)
            .bind(format!("D{rank}"))
            .fetch_one(&self.db)
            .await
            .unwrap()
    }

    /// Utilisateur avec un pseudo en jeu `<nom>#0001` valable depuis 2020.
    pub async fn user(&self, name: &str) -> Uuid {
        let id = self.user_without_name(name).await;
        sqlx::query("insert into in_game_names (user_id, name, valid_from) values ($1, $2, '2020-01-01T00:00:00Z')")
            .bind(id)
            .bind(format!("{name}#0001"))
            .execute(&self.db)
            .await
            .unwrap();
        id
    }

    pub async fn user_without_name(&self, name: &str) -> Uuid {
        sqlx::query_scalar("insert into users (discord_id, discord_username) values ($1, $2) returning id")
            .bind(format!("d-{name}"))
            .bind(name)
            .fetch_one(&self.db)
            .await
            .unwrap()
    }

    pub async fn team(&self, name: &str) -> Uuid {
        sqlx::query_scalar("insert into teams (organization_id, name) values ($1, $2) returning id")
            .bind(self.org)
            .bind(name)
            .fetch_one(&self.db)
            .await
            .unwrap()
    }

    pub async fn season_team(&self, season: Uuid, team: Uuid, division: Option<Uuid>) -> Uuid {
        sqlx::query_scalar(
            "insert into season_teams (organization_id, season_id, team_id, division_id) values ($1, $2, $3, $4) returning id",
        )
        .bind(self.org)
        .bind(season)
        .bind(team)
        .bind(division)
        .fetch_one(&self.db)
        .await
        .unwrap()
    }

    pub async fn roster(&self, season: Uuid, season_team: Uuid, user: Uuid, captain: bool) {
        sqlx::query(
            "insert into roster_entries (organization_id, season_id, season_team_id, user_id, is_captain, joined_at)
             values ($1, $2, $3, $4, $5, '2020-01-01T00:00:00Z')",
        )
        .bind(self.org)
        .bind(season)
        .bind(season_team)
        .bind(user)
        .bind(captain)
        .execute(&self.db)
        .await
        .unwrap();
    }

    /// Équipe inscrite avec `n` joueurs (le premier capitaine). Renvoie (season_team, joueurs).
    pub async fn team_with_players(&self, season: Uuid, name: &str, division: Option<Uuid>, n: usize) -> (Uuid, Vec<Uuid>) {
        let team = self.team(name).await;
        let st = self.season_team(season, team, division).await;
        let mut users = vec![];
        for i in 0..n {
            let u = self.user(&format!("{name}{i}")).await;
            self.roster(season, st, u, i == 0).await;
            users.push(u);
        }
        (st, users)
    }

    pub async fn week(&self, division: Uuid, index: i32, kind: &str) -> Uuid {
        sqlx::query_scalar(
            "insert into weeks (organization_id, division_id, index, starts_at, ends_at, kind)
             values ($1, $2, $3, '2027-01-04T00:00:00Z', '2027-01-10T23:59:59Z', $4::week_kind) returning id",
        )
        .bind(self.org)
        .bind(division)
        .bind(index)
        .bind(kind)
        .fetch_one(&self.db)
        .await
        .unwrap()
    }

    /// Match validé (ou forfait si `forfeit`), manches 1..n gagnées par `winners`. En pré-saison, publie la semaine.
    pub async fn played_match(
        &self,
        division: Uuid,
        week: Uuid,
        a: Uuid,
        b: Uuid,
        kind: &str,
        winners: &str,
        forfeit: Option<&str>,
    ) -> Uuid {
        let playoff = kind == "playoff";
        let id: Uuid = sqlx::query_scalar(
            "insert into matches (organization_id, division_id, week_id, original_week_id, team_a_id, team_b_id, kind, status,
                                  forfeit_loser, playoff_round, playoff_position, scheduled_at)
             values ($1, $2, $3, $3, $4, $5, $6::match_kind, $7::match_status, $8, $9, $10, '2027-01-06T20:00:00Z') returning id",
        )
        .bind(self.org)
        .bind(division)
        .bind(week)
        .bind(a)
        .bind(b)
        .bind(kind)
        .bind(if forfeit.is_some() { "forfeit" } else { "validated" })
        .bind(forfeit)
        .bind(playoff.then_some(1))
        .bind(playoff.then_some(0))
        .fetch_one(&self.db)
        .await
        .unwrap();
        if kind == "preseason" {
            self.publish(week).await;
        }
        for (i, w) in winners.chars().enumerate() {
            self.game(id, i as i32 + 1, "SZ", "scorch-gorge", &w.to_string()).await;
        }
        id
    }

    /// Semaine de pré-saison publiée : ses matchs sont visibles.
    pub async fn publish(&self, week: Uuid) {
        sqlx::query("update weeks set published_at = coalesce(published_at, starts_at) where id = $1")
            .bind(week)
            .execute(&self.db)
            .await
            .unwrap();
    }

    /// Cartes imposées des semaines de pré-saison existantes, exigées à la publication.
    pub async fn preseason_maps(&self) {
        sqlx::query(
            "insert into week_games (organization_id, week_id, number, mode, stage)
             select w.organization_id, w.id, n, 'SZ', 'scorch-gorge' from weeks w, generate_series(1, 7) n
             where w.kind = 'preseason' on conflict do nothing",
        )
        .execute(&self.db)
        .await
        .unwrap();
    }

    pub async fn game(&self, m: Uuid, number: i32, mode: &str, stage: &str, winner: &str) {
        sqlx::query("insert into games (organization_id, match_id, number, mode, stage, winner) values ($1, $2, $3, $4, $5, $6)")
            .bind(self.org)
            .bind(m)
            .bind(number)
            .bind(mode)
            .bind(stage)
            .bind(winner)
            .execute(&self.db)
            .await
            .unwrap();
    }

    /// Événements du bot enfilés jusqu'ici : `(kind, payload)`, dans l'ordre de création.
    pub async fn events(&self) -> Vec<(String, serde_json::Value)> {
        let events: Vec<(String, serde_json::Value)> =
            sqlx::query_as("select kind, payload from bot_events order by created_at, id").fetch_all(&self.db).await.unwrap();
        for (kind, _) in &events {
            assert!(splat_db::bot_events::KINDS.contains(&kind.as_str()), "kind « {kind} » absent de bot_events::KINDS");
        }
        events
    }

    pub async fn count(&self, sql: &'static str) -> i64 {
        sqlx::query_scalar(sql).fetch_one(&self.db).await.unwrap()
    }
}
