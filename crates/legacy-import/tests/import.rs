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

/// Ajouts au jeu de `legacy-schema.sql` : replis du pseudo, date de match, date d'inscription.
const EXTRA: &str = "
    INSERT INTO users (id, discord_id, discord_username, username) VALUES (4, '444', NULL, 'compte_quatre'), (5, '555', NULL, NULL);
    UPDATE game SET date = '2024-01-03 20:30' WHERE id = 1;
    UPDATE registration SET created_at = '2023-12-20 12:00' WHERE team_id = 1;
    -- Capitaines : un membre (10) désigné par `team.captain_user_id`, un utilisateur (4) qui n'est pas dans `team_member`.
    UPDATE team SET captain_user_id = 10 WHERE id = 3;
    UPDATE team SET captain_user_id = 4 WHERE id = 1;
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
        "select concat_ws('|', s.name, t.name, u.discord_id, r.is_captain, r.joined_at, r.left_at)
         from roster_entries r join seasons s on s.id = r.season_id join season_teams st on st.id = r.season_team_id
         join teams t on t.id = st.team_id join users u on u.id = r.user_id",
        "select concat_ws('|', s.name, t.name, p.automatic, p.status, m.status)
         from postponements p join matches m on m.id = p.match_id join season_teams st on st.id = p.season_team_id
         join seasons s on s.id = st.season_id join teams t on t.id = st.team_id",
        "select concat_ws('|', m.status, u.discord_id, d.reason, d.status, d.resolution)
         from disputes d join matches m on m.id = d.match_id left join users u on u.id = d.opened_by",
        "select concat_ws('|', m.status, u.discord_id, p.starts_at, p.status)
         from slot_proposals p join matches m on m.id = p.match_id join users u on u.id = p.proposed_by",
        "select concat_ws('|', l.entity, l.legacy_id,
                          coalesce((select name from seasons where id = l.new_id), (select name from teams where id = l.new_id),
                                   (select discord_id from users where id = l.new_id),
                                   (select s.name || '/' || d.name from divisions d join seasons s on s.id = d.season_id
                                    where d.id = l.new_id)))
         from legacy_ids l",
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
        ("teams", 8),    // 10 anciennes : 1 absorbée, 1 exclue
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
        rows("select discord_id || '=' || discord_username from users where discord_id in ('111', '444', '555') order by 1")
            .await;
    assert_eq!(users, ["111=pseudo_un", "444=compte_quatre", "555=555"]);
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
        ["Beta Crew", "Delta", "Gamma Ink", "Gamma Ink Team", "Omega", "Zeta Zone", "Zeta Zone II", "alpha squids"]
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
async fn import_historique(pool: PgPool) {
    let s = legacy(&pool).await;
    let d = decisions(&s, &actions());
    let imported = run(&pool, &s, &d).await.unwrap();
    assert!(imported.counts.ok, "{:?}", imported.counts);
    let l = &imported.counts.lignes;
    let expected = [
        ("roster_entries", 22),
        ("postponements", 1),
        ("disputes", 4),
        ("slot_proposals", 4),
        ("team_member_copies", 12),
        ("team_member_sans_discord_id", 1),
        ("team_member_ecartes_par_keep_in", 1),
        ("team_member_equipe_exclue", 0),
        ("team_member_equipe_sans_saison_jouee", 0),
        ("roster_entrees_retirees_par_keep_in", 2),
        ("capitaines_hors_team_member", 1),
        ("match_report_sans_inscription", 1),
        ("match_report_exclus_avec_leur_match", 1),
        ("contestations_exclues_avec_leur_match", 1),
        ("match_proposal_proposeur_sans_discord_id", 1),
        ("match_proposal_exclues_avec_leur_match", 1),
        ("non_repris_player", 3),
        ("non_repris_transfer", 2),
        ("non_repris_push_subscription", 0),
        ("non_repris_team_stat", 3),
        ("non_repris_match_result_non_contestes", 1),
        ("non_repris_game_result_non_contestes", 2),
    ];
    for (k, v) in expected {
        assert_eq!(l[k], v, "{k}");
    }
    assert!(imported.counts.controles.iter().any(|c| c.controle.starts_with("roster_entries")));
    let rows = |sql: &'static str| text_rows(&pool, sql);

    // Rosters : le même roster dans chaque saison jouée, capitaine par rôle ou par `team.captain_user_id`,
    // l'équipe fusionnée (2 → 1) sans doublon, `keep_in` pour l'utilisateur 1, aucun membre inventé.
    let r = rows(
        "select concat_ws('|', s.name, t.name, u.discord_id, r.is_captain, r.joined_at, r.left_at)
         from roster_entries r join seasons s on s.id = r.season_id join season_teams st on st.id = r.season_team_id
         join teams t on t.id = st.team_id join users u on u.id = r.user_id
         where u.discord_id in ('111', '222', '444', 'd10', 'd11')",
    )
    .await;
    assert_eq!(
        r,
        [
            "Saison A|Beta Crew|d10|t|2024-01-01 09:00:00+00",
            "Saison A|Beta Crew|d11|f|2024-01-01 09:00:00+00",
            "Saison A|Delta|222|t|2024-02-01 09:00:00+00",
            "Saison A|alpha squids|111|t|2024-03-01 09:00:00+00", // le plus ancien `joined_at` de la fusion
            "Saison B|Beta Crew|d10|t|2024-01-01 09:00:00+00",
            "Saison B|Beta Crew|d11|f|2024-01-01 09:00:00+00",
            "Saison B|Delta|222|t|2024-02-01 09:00:00+00",
            "Saison B|alpha squids|111|t|2024-03-01 09:00:00+00",
        ]
    );
    assert_eq!(count(&pool, "roster_entries").await, 22);
    let active: i64 = sqlx::query_scalar("select count(distinct (season_id, user_id)) from roster_entries where left_at is null")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(active, 22);

    // Report : approuvé, non automatique, sur l'inscription de l'équipe dans la saison du match.
    assert_eq!(
        rows("select concat_ws('|', s.name, t.name, p.automatic, p.status, m.status) from postponements p join matches m on m.id = p.match_id join season_teams st on st.id = p.season_team_id join seasons s on s.id = st.season_id join teams t on t.id = st.team_id").await,
        ["Saison A|alpha squids|f|approved|validated"]
    );
    // Litiges : résolus si le match est validé ou forfait, ouverts sinon ; opened_by NULL sans discord_id.
    let default = "Contestation reprise de l'ancienne plateforme";
    let resolution = "Reprise de l'ancienne plateforme";
    assert_eq!(
        rows("select concat_ws('|', m.status, coalesce(u.discord_id, '-'), d.reason, d.status, d.resolution) from disputes d join matches m on m.id = d.match_id left join users u on u.id = d.opened_by").await,
        [
            format!("forfeit|222|{default}|resolved|{resolution}"),
            format!("unscheduled|-|{default}|open"),
            format!("validated|111|{default}|resolved|{resolution}"),
            format!("validated|111|score faux|resolved|{resolution}"),
        ]
    );
    // Créneaux : pending → open, accepted → accepted, rejected et counter → withdrawn ; proposeur sans discord_id ignoré.
    assert_eq!(
        rows("select concat_ws('|', u.discord_id, p.starts_at, p.status) from slot_proposals p join users u on u.id = p.proposed_by").await,
        [
            "111|2024-01-02 20:00:00+00|open",
            "222|2024-01-09 19:00:00+00|accepted",
            "d10|2024-01-16 19:00:00+00|withdrawn",
            "d11|2024-01-17 19:00:00+00|withdrawn",
        ]
    );
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn controle_de_comptage_de_l_historique_en_echec(pool: PgPool) {
    let s = legacy(&pool).await;
    let d = decisions(&s, &actions());
    // Un déclencheur fait disparaître en silence les litiges : le contrôle des contestations doit le voir.
    sqlx::raw_sql(
        "CREATE FUNCTION perdre() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RETURN NULL; END $$;
         CREATE TRIGGER perdre BEFORE INSERT ON disputes FOR EACH ROW EXECUTE FUNCTION perdre();",
    )
    .execute(&pool)
    .await
    .unwrap();
    match run(&pool, &s, &d).await {
        Err(Failure::Counts(c)) => {
            let failed: Vec<_> = c.controles.iter().filter(|x| x.attendu != x.obtenu).map(|x| x.controle).collect();
            assert_eq!(failed, ["contestations = disputes + exclues avec leur match"]);
        }
        _ => panic!("échec de comptage attendu"),
    }
    // Rollback complet : y compris les tables de #51 et les rosters déjà écrits.
    all_empty(&pool).await;
}

#[sqlx::test(migrator = "splat_db::MIGRATOR")]
async fn conflit_de_roster_sans_decision_refuse(pool: PgPool) {
    let s = legacy(&pool).await;
    let mut a = actions();
    a.retain(|(k, _)| *k != "roster:1:1");
    let d = decisions(&s, &a);
    assert!(matches!(run(&pool, &s, &d).await, Err(Failure::Precondition { code: "DECISIONS_INCOMPLETE", .. })));
    all_empty(&pool).await;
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
    // Un déclencheur fait disparaître en silence les matchs non joués : le contrôle `game` doit le voir.
    sqlx::raw_sql(
        "CREATE FUNCTION perdre() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN IF NEW.status = 'unscheduled' THEN RETURN NULL; END IF; RETURN NEW; END $$;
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

fn etl(args: &[&str], legacy: &str, target: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_etl"))
        .arg("import")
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

    for o in [&o, &o2] {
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
            "pseudo",
            "joueur_",
            "compte_",
            "111",
            "444",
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
