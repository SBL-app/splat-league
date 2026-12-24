//! Import en une transaction (#51), sur un Postgres réel. La base jetable de `#[sqlx::test]` sert de nouvelle base
//! (schéma `public`) ; l'ancienne base synthétique est chargée dans le schéma `legacy` de la même base.
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Output};

use serde_json::{Value, json};
use splat_legacy_import::check::{Finding, analyze};
use splat_legacy_import::decisions::{Decisions, parse, validate};
use splat_legacy_import::import::{Failure, Imported, Params, import};
use splat_legacy_import::legacy::LegacySnapshot;
use splat_legacy_import::legacy::read::read_snapshot;
use sqlx::{PgConnection, PgPool, Row};
use uuid::Uuid;

/// Ajouts au jeu de `legacy-schema.sql` : replis du pseudo, date de match, date d'inscription ; pour #52, un capitaine
/// hors `team_member`, des membres d'une équipe exclue et d'une équipe sans match, reports, contestations, propositions.
const EXTRA: &str = "
    INSERT INTO users (id, discord_id, discord_username, username) VALUES (4, '987654321000000444', NULL, 'compte_quatre'), (5, '987654321000000555', NULL, NULL);
    UPDATE game SET date = '2024-01-03 20:30' WHERE id = 1;
    UPDATE registration SET created_at = '2023-12-20 12:00' WHERE team_id = 1;
    UPDATE team SET captain_user_id = 2 WHERE id = 4;
    UPDATE team SET captain_user_id = 4 WHERE id = 1;
    UPDATE team SET captain_user_id = 1 WHERE id = 7;
    INSERT INTO team_member (team_id, user_id, role, joined_at) VALUES (2, 4, 'member', '2024-04-01 10:00');
    INSERT INTO team (id, name) VALUES (11, 'Kappa');
    INSERT INTO team_member (team_id, user_id, role, joined_at) VALUES (7, 10, 'member', '2024-01-01 10:00'), (11, 11, 'captain', '2024-01-01 10:00');
    CREATE TABLE match_report (
        id serial PRIMARY KEY, game_id int NOT NULL, team_id int NOT NULL, requested_by_id int NOT NULL, reason text,
        is_admin_forced boolean NOT NULL DEFAULT false, created_at timestamp NOT NULL
    );
    INSERT INTO match_report (game_id, team_id, requested_by_id, reason, created_at) VALUES
        (1, 2, 1, 'motif', '2024-01-02 18:00'), (11, 10, 1, NULL, '2024-01-02 18:00');
    CREATE TABLE match_result (
        id serial PRIMARY KEY, game_id int NOT NULL, submitted_by_id int NOT NULL, team_id int NOT NULL, score1 int NOT NULL,
        score2 int NOT NULL, status varchar(20) NOT NULL DEFAULT 'pending', contest_reason text, validated_at timestamp,
        created_at timestamp NOT NULL, reminder_sent_at timestamp
    );
    INSERT INTO match_result (game_id, submitted_by_id, team_id, score1, score2, status, contest_reason, created_at) VALUES
        (1, 1, 1, 4, 2, 'contested', 'Score inversé', '2024-01-04 09:00'),
        (13, 3, 3, 0, 0, 'contested', '  ', '2024-01-04 09:00'),
        (2, 1, 1, 3, 4, 'validated', NULL, '2024-01-04 09:00'),
        (11, 1, 10, 4, 0, 'contested', NULL, '2024-01-04 09:00');
    CREATE TABLE game_result (
        id serial PRIMARY KEY, game_id int NOT NULL, submitted_by_team_id int NOT NULL, submitted_by_id int NOT NULL,
        score1 int NOT NULL, score2 int NOT NULL, status varchar(30) NOT NULL, responded_by_id int, responded_at timestamp,
        created_at timestamp NOT NULL
    );
    INSERT INTO game_result (game_id, submitted_by_team_id, submitted_by_id, score1, score2, status, created_at) VALUES
        (4, 5, 2, 4, 0, 'disputed', '2024-01-05 09:00'), (5, 3, 2, 3, 2, 'confirmed', '2024-01-05 09:00');
    INSERT INTO match_proposal (game_id, proposer_id, receiver_id, proposed_date, status, created_at) VALUES
        (2, 1, 2, '2024-01-10 21:00', 'accepted', '2024-01-08 12:00'),
        (2, 2, 1, '2024-01-11 21:00', 'rejected', '2024-01-08 12:00'),
        (2, 2, 1, '2024-01-12 21:00', 'counter', '2024-01-08 12:00'),
        (2, 3, 1, '2024-01-13 21:00', 'pending', '2024-01-08 12:00'),
        (11, 1, 2, '2024-01-14 21:00', 'pending', '2024-01-08 12:00');
";

/// Connexion détachée du pool (elle garde son `search_path`), sur le schéma `legacy`.
async fn legacy_conn(pool: &PgPool) -> PgConnection {
    let mut conn = pool.acquire().await.unwrap().detach();
    sqlx::raw_sql("CREATE SCHEMA IF NOT EXISTS legacy; SET search_path TO legacy").execute(&mut conn).await.unwrap();
    conn
}

async fn legacy(pool: &PgPool) -> LegacySnapshot {
    let mut conn = legacy_conn(pool).await;
    sqlx::raw_sql(include_str!("legacy-schema.sql")).execute(&mut conn).await.unwrap();
    sqlx::raw_sql(EXTRA).execute(&mut conn).await.unwrap();
    read_snapshot(&mut conn).await.unwrap()
}

/// Décisions du jeu synthétique : les quatre décisions de match, une fusion par la casse déjà faite (1 ← 2),
/// une équipe exclue, un renommage, des rangs et un premier lundi décidés.
fn actions() -> Vec<(&'static str, Value)> {
    vec![
        ("division:3", json!({ "action": "set_rank", "rank": 1 })),
        ("division:4", json!({ "action": "set_rank", "rank": 2 })),
        ("division:5", json!({ "action": "set_rank", "rank": 3 })),
        ("match:3", json!({ "action": "historical", "score": [4, 3] })),
        ("match:5", json!({ "action": "historical", "score": [3, 2] })),
        ("match:6", json!({ "action": "unplayed" })),
        ("match:7", json!({ "action": "historical", "score": [4, 1], "week": 2 })),
        ("match:8", json!({ "action": "forfeit", "loser": "team2", "division": 1 })),
        ("match:9", json!({ "action": "forfeit", "loser": "team1" })),
        ("match:11", json!({ "action": "exclude" })),
        ("match:12", json!({ "action": "forfeit", "loser": "team1" })),
        ("match:13", json!({ "action": "unplayed" })),
        ("match:14", json!({ "action": "historical", "score": [4, 1] })),
        ("roster:1:1", json!({ "action": "keep_in", "team": 1 })),
        ("roster:1:2", json!({ "action": "keep_in", "team": 1 })),
        ("season-team:3:1", json!({ "action": "set_division", "division": 1 })),
        ("season-team:3:2", json!({ "action": "set_division", "division": 3 })),
        // Apparaît une fois `match:8` rattaché à la division 1.
        ("season-team:6:1", json!({ "action": "set_division", "division": 1 })),
        ("season-team:10:2", json!({ "action": "set_division", "division": 3 })),
        ("season:3", json!({ "action": "set_first_monday", "first_monday": "2024-09-02" })),
        ("team-case:8", json!({ "action": "keep_separate", "rename": { "9": "Zeta Zone II" } })),
        ("team-near:4-5", json!({ "action": "keep_separate" })),
        ("team:7", json!({ "action": "exclude" })),
        ("team:11", json!({ "action": "import" })),
    ]
}

fn doc(findings: &[Finding], actions: &[(&str, Value)]) -> Decisions {
    let mut map = serde_json::Map::new();
    for (key, v) in actions {
        let mut v = v.clone();
        if let Some(f) = findings.iter().find(|f| f.key == *key) {
            v["expected"] = f.expected.clone();
        }
        map.insert(key.to_string(), v);
    }
    parse(json!({ "version": 1, "decisions": map }).to_string().as_bytes()).unwrap()
}

/// `expected` recopié des constats, calculés après les décisions (une décision peut faire naître un constat).
fn decisions(s: &LegacySnapshot, actions: &[(&str, Value)]) -> Decisions {
    let mut d = doc(&analyze(s, None).findings, actions);
    d = doc(&analyze(s, Some(&d)).findings, actions);
    d
}

fn params(guild: &str) -> Params {
    Params { guild_id: guild.into(), organization_name: "Org test".into(), league_name: "Ligue test".into() }
}

async fn run(pool: &PgPool, s: &LegacySnapshot, d: &Decisions) -> Result<Imported, Failure> {
    import(pool, s, d, &params("g-test")).await
}

async fn count(pool: &PgPool, table: &str) -> i64 {
    sqlx::query(sqlx::AssertSqlSafe(format!("select count(*) from {table}"))).fetch_one(pool).await.unwrap().get(0)
}

const TABLES: [&str; 14] = [
    "organizations",
    "leagues",
    "users",
    "seasons",
    "divisions",
    "teams",
    "season_teams",
    "weeks",
    "matches",
    "legacy_ids",
    "roster_entries",
    "postponements",
    "disputes",
    "slot_proposals",
];

async fn all_empty(pool: &PgPool) {
    for t in TABLES {
        assert_eq!(count(pool, t).await, 0, "{t}");
    }
}

/// Lignes texte triées octet par octet (indépendant de la collation de la base).
async fn text_rows(pool: &PgPool, sql: &str) -> Vec<String> {
    let mut rows: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_string())).fetch_all(pool).await.unwrap();
    rows.sort();
    rows
}

/// Export trié par clés naturelles, sans uuid ni `created_at` (sauf ceux qui viennent de l'ancienne base).
async fn export(pool: &PgPool) -> Vec<String> {
    let queries = [
        "select concat_ws('|', discord_guild_id, name, timezone) from organizations",
        "select name from leagues",
        "select concat_ws('|', discord_id, discord_username) from users",
        "select concat_ws('|', name, status, first_monday, catchup_weeks) from seasons",
        "select concat_ws('|', s.name, d.rank, d.name) from divisions d join seasons s on s.id = d.season_id",
        "select name from teams",
        "select concat_ws('|', s.name, t.name, d.name, case when st.created_at < '2024-01-01' then st.created_at::text end)
         from season_teams st join seasons s on s.id = st.season_id join teams t on t.id = st.team_id
         left join divisions d on d.id = st.division_id",
        "select concat_ws('|', s.name, d.rank, w.index, w.starts_at, w.ends_at, w.kind, w.map_mode)
         from weeks w join divisions d on d.id = w.division_id join seasons s on s.id = d.season_id",
        "select concat_ws('|', s.name, d.rank, w.index, ta.name, tb.name, m.kind, m.status, m.scheduled_at, m.forfeit_loser,
                          m.historical_score_a, m.historical_score_b, m.week_id = m.original_week_id)
         from matches m join divisions d on d.id = m.division_id join seasons s on s.id = d.season_id
         join weeks w on w.id = m.week_id
         join season_teams a on a.id = m.team_a_id join teams ta on ta.id = a.team_id
         join season_teams b on b.id = m.team_b_id join teams tb on tb.id = b.team_id",
        "select concat_ws('|', l.entity, l.legacy_id,
                          coalesce((select name from seasons where id = l.new_id), (select name from teams where id = l.new_id),
                                   (select discord_id from users where id = l.new_id),
                                   (select s.name || '/' || d.name from divisions d join seasons s on s.id = d.season_id
                                    where d.id = l.new_id)))
         from legacy_ids l",
        "select concat_ws('|', s.name, t.name, u.discord_id, r.is_captain, r.joined_at, r.left_at)
         from roster_entries r join seasons s on s.id = r.season_id join season_teams st on st.id = r.season_team_id
         join teams t on t.id = st.team_id join users u on u.id = r.user_id",
        "select concat_ws('|', m.scheduled_at, t.name, p.automatic, p.status, p.created_at)
         from postponements p join matches m on m.id = p.match_id join season_teams st on st.id = p.season_team_id
         join teams t on t.id = st.team_id",
        "select concat_ws('|', m.scheduled_at, u.discord_id, d.reason, d.status, d.resolution, d.created_at)
         from disputes d join matches m on m.id = d.match_id left join users u on u.id = d.opened_by",
        "select concat_ws('|', u.discord_id, p.starts_at, p.status, p.created_at)
         from slot_proposals p join users u on u.id = p.proposed_by",
    ];
    let mut out = vec![];
    for q in queries {
        out.push(format!("== {q}"));
        out.extend(text_rows(pool, q).await);
    }
    out
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn import_nominal(pool: PgPool) {
    let s = legacy(&pool).await;
    let d = decisions(&s, &actions());
    assert_eq!(validate(&analyze(&s, Some(&d)).findings, &s, &d), []);
    let imported = run(&pool, &s, &d).await.unwrap();
    assert!(imported.counts.ok, "{:?}", imported.counts);

    let lignes = &imported.counts.lignes;
    let expected = [
        ("organizations", 1),
        ("leagues", 1),
        ("users", 13),  // 14 anciens, dont 1 sans discord_id
        ("seasons", 3), // y compris la saison vide
        ("divisions", 5),
        ("teams", 9),    // 11 anciennes : 1 absorbée, 1 exclue
        ("matches", 14), // 15 anciens, 1 exclu
        ("equipes_absorbees", 1),
        ("equipes_exclues", 1),
        ("matchs_exclus", 1),
        ("utilisateurs_sans_discord_id", 1),
    ];
    for (k, v) in expected {
        assert_eq!(lignes[k], v, "{k}");
    }
    let rows = |sql: &'static str| text_rows(&pool, sql);
    let status: Vec<String> = rows("select status || ':' || count(*) from matches group by status").await;
    assert_eq!(status, ["forfeit:4", "unscheduled:2", "validated:8"]);
    assert_eq!(count(&pool, "games").await, 0);

    // Organisation et ligue.
    assert_eq!(
        rows("select concat_ws('|', discord_guild_id, name, timezone, admin_role_id) from organizations").await,
        ["g-test|Org test|Europe/Paris"]
    );
    // Utilisateurs : pseudo Discord, sinon `username`, sinon l'id Discord.
    let users =
        rows("select discord_id || '=' || discord_username from users where discord_id in ('987654321000000111', '987654321000000444', '987654321000000555') order by 1")
            .await;
    assert_eq!(
        users,
        ["987654321000000111=PseudoSecretUn", "987654321000000444=compte_quatre", "987654321000000555=987654321000000555"]
    );
    // Saisons : terminées, premier lundi d'après la date de début (lundi précédent) ou la décision.
    let seasons = rows("select concat_ws('|', name, status, first_monday, catchup_weeks) from seasons order by name").await;
    assert_eq!(seasons, ["Saison A|finished|2024-01-01|1", "Saison B|finished|2024-06-03|1", "Saison C|finished|2024-09-02|1"]);
    // Divisions : rang d'après le nom ou la décision.
    let divisions = rows(
        "select concat_ws('|', s.name, d.rank, d.name, d.playoff_teams) from divisions d join seasons s on s.id = d.season_id order by 1",
    )
    .await;
    assert_eq!(
        divisions,
        [
            "Saison A|1|Division 1",
            "Saison A|2|Division 2",
            "Saison B|1|Division 1",
            "Saison B|2|Division 1 bis",
            "Saison B|3|Elite"
        ]
    );
    // Équipes : nom de la variante la plus récente, renommage décidé, équipe exclue absente.
    let teams = rows("select name from teams order by name").await;
    assert_eq!(
        teams,
        ["Beta Crew", "Delta", "Gamma Ink", "Gamma Ink Team", "Kappa", "Omega", "Zeta Zone", "Zeta Zone II", "alpha squids"]
    );
    // Inscriptions : division des matchs ou décidée, NULL sans match ; date d'inscription d'origine (heure de Paris).
    let st = rows(
        "select concat_ws('|', s.name, t.name, coalesce(d.name, '-'), case when st.created_at < '2024-01-01' then st.created_at::text end)
         from season_teams st join seasons s on s.id = st.season_id join teams t on t.id = st.team_id
         left join divisions d on d.id = st.division_id where t.name in ('alpha squids', 'Beta Crew', 'Delta') order by 1",
    )
    .await;
    assert_eq!(
        st,
        [
            "Saison A|Beta Crew|Division 1",
            "Saison A|Delta|Division 1",
            "Saison A|alpha squids|Division 1|2023-12-20 11:00:00+00",
            "Saison B|Beta Crew|Division 1",
            "Saison B|Delta|Division 1",
            "Saison B|alpha squids|Division 1",
        ]
    );
    // Semaines : 1..max(index) des divisions qui ont un match, bornes de `build_season_weeks`.
    let weeks = rows(
        "select concat_ws('|', s.name, d.rank, count(*), min(w.starts_at), bool_and(w.kind = 'regular' and w.map_mode = 'imposed'))
         from weeks w join divisions d on d.id = w.division_id join seasons s on s.id = d.season_id group by s.name, d.rank",
    )
    .await;
    assert_eq!(
        weeks,
        [
            "Saison A|1|4|2023-12-31 23:00:00+00|t",
            "Saison A|2|1|2023-12-31 23:00:00+00|t",
            "Saison B|1|6|2024-06-02 22:00:00+00|t",
            "Saison B|2|1|2024-06-02 22:00:00+00|t"
        ]
    );
    // Matchs : conforme, forfait conforme, et les quatre décisions (exclu absent).
    let m = |id: i64| {
        let new = imported.mapping.iter().find(|x| x.0 == "match" && x.1 == id).map(|x| x.2);
        let pool = pool.clone();
        async move {
            let Some(new) = new else { return "absent".to_string() };
            sqlx::query_scalar::<_, String>(
                "select concat_ws('|', w.index, m.status, m.historical_score_a, m.historical_score_b, m.forfeit_loser, m.scheduled_at,
                                  m.week_id = m.original_week_id, m.kind)
                 from matches m join weeks w on w.id = m.week_id where m.id = $1",
            )
            .bind(new)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    assert_eq!(m(1).await, "1|validated|4|2|2024-01-03 19:30:00+00|t|regular"); // conforme, `winner` ignoré
    assert_eq!(m(4).await, "1|forfeit|B|t|regular"); // forfait conforme : équipe 2 forfaitaire
    assert_eq!(m(5).await, "4|validated|3|2|t|regular"); // historical
    assert_eq!(m(7).await, "2|validated|4|1|t|regular"); // historical, semaine décidée
    assert_eq!(m(12).await, "5|forfeit|A|t|regular"); // forfeit décidé
    assert_eq!(m(13).await, "1|unscheduled|t|regular"); // unplayed
    assert_eq!(m(11).await, "absent"); // exclude

    // legacy_ids : équipe absorbée → uuid canonique ; pas de ligne pour l'utilisateur sans discord_id ni l'équipe exclue.
    let legacy = |entity: &'static str, id: i32| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, Uuid>("select new_id from legacy_ids where entity = $1 and legacy_id = $2")
                .bind(entity)
                .bind(id)
                .fetch_optional(&pool)
                .await
                .unwrap()
        }
    };
    assert!(legacy("team", 1).await.is_some());
    assert_eq!(legacy("team", 2).await, legacy("team", 1).await);
    assert_eq!(legacy("team", 7).await, None);
    assert_eq!(legacy("user", 3).await, None);
    assert!(legacy("user", 1).await.is_some() && legacy("season", 3).await.is_some() && legacy("division", 5).await.is_some());
    for e in ["season", "division", "team", "user"] {
        let mapped = imported.mapping.iter().filter(|m| m.0 == e).count() as i64;
        let n: i64 =
            sqlx::query_scalar("select count(*) from legacy_ids where entity = $1").bind(e).fetch_one(&pool).await.unwrap();
        assert_eq!(n, mapped, "{e}");
    }

    // Le classement d'une division importée se calcule (score historique, forfaits).
    let division = legacy("division", 1).await.unwrap();
    let standings = splat_db::standings::division_standings(&pool, division).await.unwrap().unwrap();
    assert_eq!(standings.rows.len(), 5);
    assert_eq!(standings.rows.iter().map(|r| r.row.wins).sum::<i32>(), 6);
    assert_eq!(standings.rows[0].row.points, 6);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn import_rejouable(pool: PgPool) {
    let s = legacy(&pool).await;
    let d = decisions(&s, &actions());
    run(&pool, &s, &d).await.unwrap();

    // Seconde base neuve, migrée de la même façon.
    let db = pool.connect_options().get_database().unwrap().to_string();
    // Noms limités à 63 octets : un suffixe tronqué retomberait sur le nom de la base de test.
    let other = format!("bis_{}", &db[db.len() - 40..]);
    sqlx::query(sqlx::AssertSqlSafe(format!("create database \"{other}\""))).execute(&pool).await.unwrap();
    let pool2 = PgPool::connect_with(pool.connect_options().as_ref().clone().database(&other)).await.unwrap();
    splat_db::MIGRATOR.run(&pool2).await.unwrap();
    run(&pool2, &s, &d).await.unwrap();

    let (a, b) = (export(&pool).await, export(&pool2).await);
    pool2.close().await;
    sqlx::query(sqlx::AssertSqlSafe(format!("drop database \"{other}\""))).execute(&pool).await.unwrap();
    assert!(a.len() > 60, "export trop court : {}", a.len());
    assert_eq!(a, b);
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn base_cible_non_vide(pool: PgPool) {
    let s = legacy(&pool).await;
    let d = decisions(&s, &actions());
    // Une organisation d'un autre serveur : refus.
    sqlx::query("insert into organizations (discord_guild_id, name) values ('autre', 'x')").execute(&pool).await.unwrap();
    assert!(matches!(run(&pool, &s, &d).await, Err(Failure::Precondition { code: "TARGET_NOT_EMPTY", .. })));
    // Celle du serveur visé : réutilisée.
    sqlx::query("update organizations set discord_guild_id = 'g-test'").execute(&pool).await.unwrap();
    run(&pool, &s, &d).await.unwrap();
    assert_eq!(count(&pool, "organizations").await, 1);

    // Second import sur la même base : refusé, aucune ligne ajoutée.
    let before = export(&pool).await;
    assert!(matches!(run(&pool, &s, &d).await, Err(Failure::Precondition { code: "TARGET_NOT_EMPTY", .. })));
    assert_eq!(export(&pool).await, before);
}

#[sqlx::test(migrations = false)]
async fn migrations_non_appliquees(pool: PgPool) {
    let s = legacy(&pool).await;
    let d = decisions(&s, &actions());
    assert!(matches!(run(&pool, &s, &d).await, Err(Failure::Precondition { code: "MIGRATIONS_NOT_APPLIED", .. })));
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn decision_manquante(pool: PgPool) {
    let s = legacy(&pool).await;
    let mut a = actions();
    a.retain(|(k, _)| *k != "match:3");
    let d = decisions(&s, &a);
    match run(&pool, &s, &d).await {
        Err(Failure::Precondition { code: "DECISIONS_INCOMPLETE", problems }) => {
            assert_eq!(problems.iter().map(|p| (p.key.as_str(), p.code)).collect::<Vec<_>>(), [("match:3", "missing")]);
        }
        _ => panic!("DECISIONS_INCOMPLETE attendu"),
    }
    all_empty(&pool).await;
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn controle_de_comptage_en_echec_rien_n_est_ecrit(pool: PgPool) {
    let s = legacy(&pool).await;
    let d = decisions(&s, &actions());
    // Un déclencheur fait disparaître en silence un match non joué (le 6, en division de rang 2, sans contestation
    // rattachée) : le contrôle `game` doit le voir.
    sqlx::raw_sql(
        "CREATE FUNCTION perdre() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN IF NEW.status = 'unscheduled' AND (SELECT rank FROM divisions WHERE id = NEW.division_id) = 2 THEN
             RETURN NULL; END IF; RETURN NEW; END $$;
         CREATE TRIGGER perdre BEFORE INSERT ON matches FOR EACH ROW EXECUTE FUNCTION perdre();",
    )
    .execute(&pool)
    .await
    .unwrap();
    match run(&pool, &s, &d).await {
        Err(Failure::Counts(c)) => {
            assert!(!c.ok);
            let failed: Vec<_> = c.controles.iter().filter(|x| x.attendu != x.obtenu).map(|x| x.controle).collect();
            assert!(failed.contains(&"game = matches + exclus") && failed.contains(&"matches unscheduled"), "{failed:?}");
        }
        _ => panic!("échec de comptage attendu"),
    }
    all_empty(&pool).await;
}

/// #52 : rosters copiés dans chaque saison jouée, fusion par la casse, `keep_in`, membres écartés et comptés.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn rosters_copies_par_saison(pool: PgPool) {
    let s = legacy(&pool).await;
    let d = decisions(&s, &actions());
    let imported = run(&pool, &s, &d).await.unwrap();
    assert!(imported.counts.ok, "{:?}", imported.counts);

    let roster = text_rows(
        &pool,
        "select concat_ws('|', t.name, s.name, u.discord_id, r.is_captain, r.joined_at, r.left_at is null)
         from roster_entries r join seasons s on s.id = r.season_id join season_teams st on st.id = r.season_team_id
         join teams t on t.id = st.team_id join users u on u.id = r.user_id
         where t.name in ('alpha squids', 'Delta')",
    )
    .await;
    // Équipe 1 ← 2 (casse) : l'utilisateur 1, membre des deux, une seule fois par saison, capitaine, arrivée la plus
    // ancienne (heure de Paris) ; l'utilisateur 4, simple membre de l'équipe 2 mais `captain_user_id` de l'équipe 1,
    // capitaine ; l'utilisateur 3 (sans discord_id) absent. Delta : l'utilisateur 1 retiré par
    // `keep_in`, il ne reste que son capitaine.
    assert_eq!(
        roster,
        [
            "Delta|Saison A|987654321000000222|t|2024-02-01 09:00:00+00|t",
            "Delta|Saison B|987654321000000222|t|2024-02-01 09:00:00+00|t",
            "alpha squids|Saison A|987654321000000111|t|2024-03-01 09:00:00+00|t",
            "alpha squids|Saison A|987654321000000444|t|2024-04-01 08:00:00+00|t",
            "alpha squids|Saison B|987654321000000111|t|2024-03-01 09:00:00+00|t",
            "alpha squids|Saison B|987654321000000444|t|2024-04-01 08:00:00+00|t",
        ]
    );
    // Roster de 9 copié tel quel dans les deux saisons ; le capitaine hors `team_member` (équipe 4) n'est pas inscrit,
    // l'équipe sans match (Kappa) n'a pas de roster. Seul ce capitaine est compté : pas celui de l'équipe exclue 7, ni
    // celui de l'équipe 1, membre par l'équipe absorbée.
    let per_team = text_rows(
        &pool,
        "select t.name || ':' || count(*) from roster_entries r join season_teams st on st.id = r.season_team_id
         join teams t on t.id = st.team_id group by t.name",
    )
    .await;
    assert_eq!(per_team, ["Beta Crew:18", "Delta:2", "alpha squids:4"]);

    let l = &imported.counts.lignes;
    let expected = [
        ("roster_entries", 24),
        ("roster_retirees_par_keep_in", 2),
        ("capitaines_hors_team_member", 1),
        ("team_member_sans_discord_id", 1),
        ("team_member_equipe_exclue", 1),
        ("team_member_sans_saison_jouee", 1),
        ("team_member_retires_par_keep_in", 1),
    ];
    for (k, v) in expected {
        assert_eq!(l[k], v, "{k}");
    }
}

/// #52 : reports, contestations et propositions de créneau des matchs importés ; le reste est compté.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn reports_litiges_et_creneaux(pool: PgPool) {
    let s = legacy(&pool).await;
    let d = decisions(&s, &actions());
    let imported = run(&pool, &s, &d).await.unwrap();
    assert!(imported.counts.ok, "{:?}", imported.counts);
    let game = |id: i64| imported.mapping.iter().find(|m| m.0 == "match" && m.1 == id).unwrap().2.to_string();
    let rows = |sql: &'static str| text_rows(&pool, sql);

    // Report de l'équipe absorbée 2 : rattaché à l'inscription de l'équipe canonique ; celui du match exclu, compté.
    let p = rows(
        "select concat_ws('|', p.match_id, t.name, p.automatic, p.status, p.created_at)
         from postponements p join season_teams st on st.id = p.season_team_id join teams t on t.id = st.team_id",
    )
    .await;
    assert_eq!(p, [format!("{}|alpha squids|f|approved|2024-01-02 17:00:00+00", game(1))]);

    let disputes = rows(
        "select concat_ws('|', d.match_id, coalesce(u.discord_id, '-'), d.reason, d.status, coalesce(d.resolution, '-'),
                          d.resolved_by is null)
         from disputes d left join users u on u.id = d.opened_by",
    )
    .await;
    let mut expected = vec![
        format!("{}|987654321000000111|Score inversé|resolved|Reprise de l'ancienne plateforme|t", game(1)),
        format!("{}|-|Contestation reprise de l'ancienne plateforme|open|-|t", game(13)),
        format!(
            "{}|987654321000000222|Contestation reprise de l'ancienne plateforme|resolved|Reprise de l'ancienne plateforme|t",
            game(4)
        ),
    ];
    expected.sort();
    assert_eq!(disputes, expected);

    let slots = rows(
        "select concat_ws('|', u.discord_id, p.starts_at, p.status) from slot_proposals p join users u on u.id = p.proposed_by",
    )
    .await;
    assert_eq!(
        slots,
        [
            "987654321000000111|2024-01-03 19:30:00+00|open",
            "987654321000000111|2024-01-10 20:00:00+00|accepted",
            "987654321000000222|2024-01-11 20:00:00+00|withdrawn",
            "987654321000000222|2024-01-12 20:00:00+00|withdrawn",
        ]
    );

    let l = &imported.counts.lignes;
    let expected = [
        ("postponements", 1),
        ("disputes", 3),
        ("slot_proposals", 4),
        ("reports_exclus_avec_leur_match", 1),
        ("contestations_exclues_avec_leur_match", 1),
        ("propositions_exclues_avec_leur_match", 1),
        ("propositions_proposeur_sans_discord_id", 1),
        ("non_repris_player", 3),
        ("non_repris_transfer", 2),
        ("non_repris_push_subscription", 0),
        ("non_repris_team_stat", 3),
        ("non_repris_resultats_non_contestes", 2),
    ];
    for (k, v) in expected {
        assert_eq!(l[k], v, "{k}");
    }
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn controle_de_comptage_des_rosters_en_echec_rien_n_est_ecrit(pool: PgPool) {
    let s = legacy(&pool).await;
    let d = decisions(&s, &actions());
    // Les capitaines disparaissent en silence des rosters : les contrôles de #52 doivent le voir, et rien de #51 ne reste.
    sqlx::raw_sql(
        "CREATE FUNCTION perdre() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN IF NEW.is_captain THEN RETURN NULL; END IF; RETURN NEW; END $$;
         CREATE TRIGGER perdre BEFORE INSERT ON roster_entries FOR EACH ROW EXECUTE FUNCTION perdre();",
    )
    .execute(&pool)
    .await
    .unwrap();
    match run(&pool, &s, &d).await {
        Err(Failure::Counts(c)) => {
            let failed: Vec<_> = c.controles.iter().filter(|x| x.attendu != x.obtenu).map(|x| x.controle).collect();
            assert_eq!(failed.len(), 2, "{failed:?}");
            assert!(failed.iter().all(|f| f.starts_with("team_member") || f.starts_with("roster_entries")), "{failed:?}");
        }
        _ => panic!("échec de comptage attendu"),
    }
    all_empty(&pool).await;
}

/// #52 : statut inconnu ou report d'une équipe non inscrite → précondition, rien n'est écrit.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn donnees_52_inexploitables(pool: PgPool) {
    let s = legacy(&pool).await;
    let d = decisions(&s, &actions());

    let mut bad = s.clone();
    bad.results[0].status = "Contested".into();
    assert!(matches!(run(&pool, &bad, &d).await, Err(Failure::Precondition { code: "UNKNOWN_LEGACY_STATUS", .. })));
    let mut bad = s.clone();
    bad.proposals[0].status = "expired".into();
    assert!(matches!(run(&pool, &bad, &d).await, Err(Failure::Precondition { code: "UNKNOWN_LEGACY_STATUS", .. })));

    // L'équipe 10 ne joue qu'en saison B ; le match 1 est en saison A.
    let mut bad = s.clone();
    bad.reports[0].team_id = 10;
    assert!(matches!(run(&pool, &bad, &d).await, Err(Failure::Precondition { code: "REPORT_TEAM_NOT_REGISTERED", .. })));
    all_empty(&pool).await;
}

fn etl(args: &[&str], legacy: &str, target: &str) -> Output {
    etl_cmd("import", args, legacy, target)
}

fn etl_cmd(command: &str, args: &[&str], legacy: &str, target: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_etl"))
        .arg(command)
        .args(args)
        .env("LEGACY_DATABASE_URL", legacy)
        .env("DATABASE_URL", target)
        .output()
        .unwrap()
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn cli_import_sans_rien_divulguer(pool: PgPool) {
    let s = legacy(&pool).await;
    let d = decisions(&s, &actions());
    let db = pool.connect_options().get_database().unwrap().to_string();
    let base = std::env::var("DATABASE_URL").unwrap();
    let target = format!("{}/{db}", base.rsplit_once('/').unwrap().0);
    let legacy_url = format!("{target}?options=-c%20search_path%3Dlegacy");
    let dir = std::env::temp_dir().join(format!("etl-import-{}-{db}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let decisions_file = dir.join("decisions.json");
    let raw: serde_json::Map<String, Value> = d
        .decisions
        .iter()
        .map(|(k, x)| {
            let mut v = Value::Object(x.fields.clone());
            v["action"] = json!(x.action);
            v["expected"] = x.expected.clone().unwrap_or(Value::Null);
            (k.clone(), v)
        })
        .collect();
    std::fs::write(&decisions_file, json!({ "version": 1, "decisions": raw }).to_string()).unwrap();
    let out = dir.join("sortie");
    let args = [
        "--decisions",
        decisions_file.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
        "--guild-id",
        "g-test",
        "--organization-name",
        "Org",
        "--league-name",
        "Ligue",
    ];

    let o = etl(&args, &legacy_url, &target);
    assert_eq!(o.status.code(), Some(0), "{}", String::from_utf8_lossy(&o.stderr));
    for f in ["correspondance.csv", "comptages.json"] {
        assert_eq!(std::fs::metadata(out.join(f)).unwrap().permissions().mode() & 0o777, 0o600, "{f}");
    }
    let csv = std::fs::read_to_string(out.join("correspondance.csv")).unwrap();
    let uuid_of = |prefix: &str| csv.lines().find(|l| l.starts_with(prefix)).map(|l| l.rsplit(';').next().unwrap().to_string());
    assert!(csv.starts_with("table;ancien_id;nouvel_uuid\n"));
    assert_eq!(uuid_of("team;2;"), uuid_of("team;1;"));
    assert!(uuid_of("match;1;").is_some() && uuid_of("match;11;").is_none() && uuid_of("user;3;").is_none());

    // Second passage : précondition, code 2, rien n'est ajouté.
    let o2 = etl(&args, &legacy_url, &target);
    assert_eq!(o2.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&o2.stderr).contains("TARGET_NOT_EMPTY"));
    assert_eq!(count(&pool, "matches").await, 14);

    // #53 : rapport des classements sur la base importée.
    let (rapport, correspondance) = (dir.join("rapport"), out.join("correspondance.csv"));
    let report_args = [
        "--decisions",
        decisions_file.to_str().unwrap(),
        "--correspondance",
        correspondance.to_str().unwrap(),
        "--out",
        rapport.to_str().unwrap(),
    ];
    let o3 = etl_cmd("report", &report_args, &legacy_url, &target);
    // Tous les écarts du jeu synthétique sont expliqués, mais le classement N de la division 4 est incalculable
    // (`set_division`, `UnknownTeam`) : code 1.
    assert_eq!(o3.status.code(), Some(1), "{}", String::from_utf8_lossy(&o3.stderr));
    let summary: Value = serde_json::from_str(String::from_utf8_lossy(&o3.stdout).split("\nécrit").next().unwrap()).unwrap();
    let counts = ["divisions", "non_explique", "divisions_n_impossible"].map(|k| summary[k].as_i64());
    assert_eq!(counts, [Some(5), Some(0), Some(1)]);
    assert!(std::fs::read_to_string(rapport.join("classements.md")).unwrap().contains("Classement N impossible"));
    for f in ["classements.md", "classements.json"] {
        assert_eq!(std::fs::metadata(rapport.join(f)).unwrap().permissions().mode() & 0o777, 0o600, "{f}");
    }

    for o in [&o, &o2, &o3] {
        let text = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        for secret in [
            "Alpha",
            "alpha",
            "Beta",
            "Zeta",
            "Gamma",
            "Delta",
            "Omega",
            "Saison",
            "Division",
            "Elite",
            "PseudoSecret",
            "joueur_",
            "compte_",
            "987654321000000111",
            "987654321000000444",
            "postgres://",
            "match:",
            "team:",
        ] {
            assert!(!text.contains(secret), "la sortie contient {secret:?}");
        }
    }
    assert!(String::from_utf8_lossy(&o.stdout).contains("\"controles\""));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Joueurs sans compte Discord (`etl players`) : rattachés aux saisons de leur ancienne équipe, fusions suivies.
#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn joueurs_de_l_ancienne_plateforme(pool: PgPool) {
    use splat_legacy_import::players::{PlayerCounts, import_players, read_players};
    let s = legacy(&pool).await;
    run(&pool, &s, &decisions(&s, &actions())).await.unwrap();
    let mut old = legacy_conn(&pool).await;
    // 1 et 2 : fiches fusionnées d'une même équipe, une saison chacune ; 3 : deux saisons ; 7 : équipe exclue.
    sqlx::raw_sql(
        "DELETE FROM player;
         INSERT INTO player (id, name, team_id) VALUES (101, ' Ana ', 1), (102, 'Bob', 2), (103, 'Cy', 3), (104, 'Dee', 7),
             (105, 'Eli', NULL), (106, '  ', 1);
         UPDATE team SET captain_id = 101 WHERE id = 1;",
    )
    .execute(&mut old)
    .await
    .unwrap();
    let players = read_players(&mut old).await.unwrap();
    let lines = async || {
        sqlx::query("select r.name, s.name as season, r.is_captain from legacy_roster r join season_teams st on st.id = r.season_team_id join seasons s on s.id = st.season_id order by 1, 2")
            .fetch_all(&pool).await.unwrap().iter()
            .map(|r| (r.get::<String, _>(0), r.get::<String, _>(1), r.get::<bool, _>(2))).collect::<Vec<_>>()
    };

    let expected = PlayerCounts {
        joueurs_lus: 6,
        joueurs_repris: 3,
        joueurs_sur_plusieurs_saisons: 1,
        joueurs_sans_pseudo: 1,
        joueurs_sans_equipe_ou_saison: 2,
        lignes_ecrites: 4,
    };
    assert_eq!(import_players(&pool, &players, "g-test", false).await.unwrap(), expected);
    assert!(lines().await.is_empty(), "à blanc : rien n'est écrit");
    assert_eq!(import_players(&pool, &players, "g-test", true).await.unwrap(), expected);
    let line = |n: &str, s: &str, c| (n.to_string(), s.to_string(), c);
    assert_eq!(
        lines().await,
        [
            line("Ana", "Saison A", true),
            line("Bob", "Saison B", false),
            line("Cy", "Saison A", false),
            line("Cy", "Saison B", false)
        ]
    );
    assert_eq!(import_players(&pool, &players, "g-test", true).await.unwrap_err().to_string(), "PLAYERS_ALREADY_IMPORTED");
    assert_eq!(import_players(&pool, &players, "autre", true).await.unwrap_err().to_string(), "ORGANIZATION_NOT_FOUND");
}
