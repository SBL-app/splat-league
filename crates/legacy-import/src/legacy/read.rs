//! Lecture de la copie : **une** transaction `REPEATABLE READ READ ONLY`, requêtes non vérifiées à la compilation
//! (le schéma de l'ancienne base n'est pas dans le cache `.sqlx`).

use anyhow::{Result, bail};
use jiff::civil::{Date, DateTime};
use sqlx::{AssertSqlSafe, PgConnection, Row, postgres::PgRow};

use super::*;

pub const REQUIRED: [&str; 7] = ["season", "division", "team", "game", "game_status", "users", "team_stat"];
pub const OPTIONAL: [&str; 9] = [
    "registration",
    "team_member",
    "match_proposal",
    "match_report",
    "match_result",
    "game_result",
    "transfer",
    "push_subscription",
    "player",
];

/// Ouvre la transaction de lecture : toute écriture échoue (SQLSTATE 25006), même sur la mauvaise base.
pub async fn begin_read_only(conn: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY").execute(conn).await?;
    Ok(())
}

pub async fn read_snapshot(conn: &mut PgConnection) -> Result<LegacySnapshot> {
    begin_read_only(conn).await?;
    let snapshot = read_all(conn).await;
    sqlx::query("ROLLBACK").execute(conn).await?;
    snapshot
}

async fn present(conn: &mut PgConnection, table: &str) -> Result<bool> {
    Ok(sqlx::query("SELECT to_regclass($1)::text IS NOT NULL").bind(table).fetch_one(conn).await?.get(0))
}

async fn rows(conn: &mut PgConnection, sql: &'static str) -> Result<Vec<PgRow>> {
    Ok(sqlx::query(sql).fetch_all(conn).await?)
}

fn date(r: &PgRow, col: &str) -> Result<Option<Date>> {
    Ok(r.try_get::<Option<String>, _>(col)?.map(|s| s.parse()).transpose()?)
}

/// Colonne lue avec `to_char(..., 'YYYY-MM-DD"T"HH24:MI:SS')`.
fn datetime(r: &PgRow, col: &str) -> Result<Option<DateTime>> {
    Ok(r.try_get::<Option<String>, _>(col)?.map(|s| s.parse()).transpose()?)
}

async fn read_all(c: &mut PgConnection) -> Result<LegacySnapshot> {
    let mut missing = vec![];
    for t in REQUIRED {
        if !present(c, t).await? {
            missing.push(t);
        }
    }
    if !missing.is_empty() {
        bail!("tables obligatoires absentes de la copie : {}", missing.join(", "));
    }
    let mut s = LegacySnapshot::default();

    for r in rows(c, "SELECT id::bigint, name, start_date::date::text AS start_date FROM season ORDER BY id").await? {
        s.seasons.push(Season { id: r.try_get(0)?, name: r.try_get("name")?, start_date: date(&r, "start_date")? });
    }
    for r in rows(c, "SELECT id::bigint, name, season_id::bigint FROM division ORDER BY id").await? {
        s.divisions.push(Division { id: r.try_get(0)?, name: r.try_get("name")?, season_id: r.try_get(2)? });
    }
    for r in rows(c, "SELECT id::bigint, name, captain_user_id::bigint FROM team ORDER BY id").await? {
        s.teams.push(Team { id: r.try_get(0)?, name: r.try_get("name")?, captain_user_id: r.try_get(2)? });
    }
    for r in rows(c, "SELECT id::bigint, name FROM game_status ORDER BY id").await? {
        s.statuses.push(GameStatus { id: r.try_get(0)?, name: r.try_get("name")? });
    }
    let games = "SELECT id::bigint, week::bigint, team1_id::bigint, team2_id::bigint, score1::bigint, score2::bigint, \
                 winner::bigint, status_id::bigint, division_id::bigint, COALESCE(is_forfeit, false) AS is_forfeit, \
                 forfeit_team::bigint, to_char(date::timestamp, 'YYYY-MM-DD\"T\"HH24:MI:SS') AS date FROM game ORDER BY id";
    for r in rows(c, games).await? {
        s.games.push(Game {
            id: r.try_get(0)?,
            week: r.try_get(1)?,
            team1_id: r.try_get(2)?,
            team2_id: r.try_get(3)?,
            score1: r.try_get(4)?,
            score2: r.try_get(5)?,
            winner: r.try_get(6)?,
            status_id: r.try_get(7)?,
            division_id: r.try_get(8)?,
            is_forfeit: r.try_get("is_forfeit")?,
            forfeit_team: r.try_get(10)?,
            date: datetime(&r, "date")?,
        });
    }
    for r in rows(c, "SELECT id::bigint, discord_id, discord_username, username FROM users ORDER BY id").await? {
        s.users.push(User {
            id: r.try_get(0)?,
            discord_id: r.try_get(1)?,
            discord_username: r.try_get(2)?,
            username: r.try_get(3)?,
        });
    }
    let stats = "SELECT id::bigint, team_id::bigint, division_id::bigint, COALESCE(points, 0)::bigint, \
                 COALESCE(wins, 0)::bigint, COALESCE(losses, 0)::bigint, COALESCE(ties, 0)::bigint, \
                 COALESCE(win_rounds, 0)::bigint, COALESCE(loose_rounds, 0)::bigint FROM team_stat ORDER BY id";
    for r in rows(c, stats).await? {
        s.team_stats.push(TeamStat {
            id: r.try_get(0)?,
            team_id: r.try_get(1)?,
            division_id: r.try_get(2)?,
            points: r.try_get(3)?,
            wins: r.try_get(4)?,
            losses: r.try_get(5)?,
            ties: r.try_get(6)?,
            win_rounds: r.try_get(7)?,
            loose_rounds: r.try_get(8)?,
        });
    }

    for t in OPTIONAL {
        if !present(c, t).await? {
            s.absent_tables.push(t.to_string());
            s.rows_read.insert(t.to_string(), 0);
            continue;
        }
        match t {
            "registration" => {
                let sql = "SELECT season_id::bigint, team_id::bigint, \
                           to_char(created_at::timestamp, 'YYYY-MM-DD\"T\"HH24:MI:SS') AS created_at FROM registration";
                for r in rows(c, sql).await? {
                    s.registrations.push(Registration {
                        season_id: r.try_get(0)?,
                        team_id: r.try_get(1)?,
                        created_at: datetime(&r, "created_at")?,
                    });
                }
            }
            "team_member" => {
                let sql = "SELECT team_id::bigint, user_id::bigint, role, joined_at::text AS joined_at FROM team_member";
                for r in rows(c, sql).await? {
                    s.members.push(TeamMember {
                        team_id: r.try_get(0)?,
                        user_id: r.try_get(1)?,
                        role: r.try_get("role")?,
                        joined_at: r.try_get("joined_at")?,
                    });
                }
            }
            "match_report" => {
                let sql = "SELECT game_id::bigint, team_id::bigint, \
                           to_char(created_at::timestamp, 'YYYY-MM-DD\"T\"HH24:MI:SS') AS created_at FROM match_report ORDER BY id";
                for r in rows(c, sql).await? {
                    s.reports.push(Report {
                        game_id: r.try_get(0)?,
                        team_id: r.try_get(1)?,
                        created_at: datetime(&r, "created_at")?,
                    });
                }
            }
            "match_proposal" => {
                let sql = "SELECT game_id::bigint, proposer_id::bigint, \
                           to_char(proposed_date::timestamp, 'YYYY-MM-DD\"T\"HH24:MI:SS') AS proposed_date, status, \
                           to_char(created_at::timestamp, 'YYYY-MM-DD\"T\"HH24:MI:SS') AS created_at FROM match_proposal ORDER BY id";
                for r in rows(c, sql).await? {
                    s.proposals.push(Proposal {
                        game_id: r.try_get(0)?,
                        proposer_id: r.try_get(1)?,
                        proposed_date: datetime(&r, "proposed_date")?,
                        status: r.try_get("status")?,
                        created_at: datetime(&r, "created_at")?,
                    });
                }
            }
            _ => {
                let sql = match t {
                    "match_result" => Some(
                        "SELECT game_id::bigint, submitted_by_id::bigint, contest_reason, status, \
                         to_char(created_at::timestamp, 'YYYY-MM-DD\"T\"HH24:MI:SS') AS created_at FROM match_result ORDER BY id",
                    ),
                    "game_result" => Some(
                        "SELECT game_id::bigint, submitted_by_id::bigint, NULL::text AS contest_reason, status, \
                         to_char(created_at::timestamp, 'YYYY-MM-DD\"T\"HH24:MI:SS') AS created_at FROM game_result ORDER BY id",
                    ),
                    _ => None,
                };
                for r in if let Some(sql) = sql { rows(c, sql).await? } else { vec![] } {
                    s.results.push(ScoreSubmission {
                        table: if t == "match_result" { "match_result" } else { "game_result" },
                        status: r.try_get("status")?,
                        game_id: r.try_get(0)?,
                        submitted_by_id: r.try_get(1)?,
                        reason: r.try_get("contest_reason")?,
                        created_at: datetime(&r, "created_at")?,
                    });
                }
                let n: i64 =
                    sqlx::query(AssertSqlSafe(format!("SELECT count(*)::bigint FROM {t}"))).fetch_one(&mut *c).await?.get(0);
                s.rows_read.insert(t.to_string(), n);
            }
        }
    }

    let counts = [
        ("season", s.seasons.len()),
        ("division", s.divisions.len()),
        ("team", s.teams.len()),
        ("game_status", s.statuses.len()),
        ("game", s.games.len()),
        ("users", s.users.len()),
        ("team_stat", s.team_stats.len()),
        ("registration", s.registrations.len()),
        ("team_member", s.members.len()),
        ("match_report", s.reports.len()),
        ("match_proposal", s.proposals.len()),
    ];
    for (t, n) in counts {
        if !s.absent_tables.iter().any(|a| a == t) {
            s.rows_read.insert(t.to_string(), n as i64);
        }
    }
    Ok(s)
}
