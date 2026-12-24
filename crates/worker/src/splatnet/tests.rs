//! Réponses synthétiques : aucune donnée réelle. Le serveur local joue Nintendo, nxapi et SplatNet 3.

use std::sync::{Arc, Mutex as StdMutex};

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode as Code, Uri};

use super::*;

const HISTORIES: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const DETAIL: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn script() -> String {
    format!(
        r#"é;const L4=`${{(null===(I4="0123456789abcdef0123456789abcdef01234567")?void 0:I4.substring(0,8))||"revision_info_not_set"}}`,x4=`10.0.0-${{L4}}`;
        params:{{id:"{HISTORIES}",metadata:{{}},name:"PrivateBattleHistoriesQuery",operationKind:"query"}}
        params:{{id:"{DETAIL}",metadata:{{}},name:"VsHistoryDetailQuery",operationKind:"query"}}"#
    )
}

fn player(npln: &str, name: &str, number: &str) -> Value {
    let id = B64.encode(format!("VsPlayer-u-moi:PRIVATE:20270106T200500_uuid:u-{npln}"));
    json!({ "id": id, "name": name, "nameId": number })
}

fn detail(id: &str, at: &str) -> Value {
    json!({ "data": { "vsHistoryDetail": {
        "id": id,
        "playedTime": at,
        "vsRule": { "rule": "AREA" },
        "vsStage": { "id": B64.encode("VsStage-1") },
        "myTeam": { "judgement": "LOSE", "players": [player("n1", "Calamar", "1234"), player("n2", "Été", "00ab")] },
        "otherTeams": [{ "judgement": "WIN", "players": [player("n3", "Poulpe", "5678")] }],
    } } })
}

fn with(path: &str, value: Value) -> Value {
    let mut d = detail("p", "2027-01-06T20:05:00Z");
    *d.pointer_mut(path).unwrap() = value;
    d
}

#[test]
fn partie_normalisee() {
    let p = |npln: &str, name: &str| ImportedPlayer { npln_id: npln.into(), name: name.into() };
    assert_eq!(
        normalize(&detail("p", "2027-01-06T20:05:00Z")).unwrap().unwrap(),
        ImportedBattle {
            id: "p".into(),
            played_at: "2027-01-06T20:05:00Z".parse().unwrap(),
            mode: Mode::SZ,
            stage: "scorch-gorge".into(),
            teams: [vec![p("n1", "Calamar#1234"), p("n2", "Été#00ab")], vec![p("n3", "Poulpe#5678")]],
            winner: 1,
        }
    );
    let won = normalize(&with("/data/vsHistoryDetail/myTeam/judgement", json!("WIN"))).unwrap().unwrap();
    assert_eq!(won.winner, 0);
}

#[test]
fn partie_ignoree_ou_format_inattendu() {
    let mut draw = with("/data/vsHistoryDetail/myTeam/judgement", json!("DRAW"));
    draw["data"]["vsHistoryDetail"]["otherTeams"][0]["judgement"] = json!("DRAW");
    for ignored in [
        draw,
        with("/data/vsHistoryDetail/otherTeams", json!([{}, {}])),
        with("/data/vsHistoryDetail/vsRule/rule", json!("TRI_COLOR")),
        with("/data/vsHistoryDetail/vsStage/id", json!(B64.encode("VsStage-25"))),
    ] {
        assert_eq!(normalize(&ignored), Ok(None));
    }
    for broken in [
        json!({ "data": { "vsHistoryDetail": null } }),
        with("/data/vsHistoryDetail/playedTime", json!("hier")),
        with("/data/vsHistoryDetail/myTeam/players/0/id", json!("pas-un-id")),
        with("/data/vsHistoryDetail/myTeam/players/0/nameId", Value::Null),
    ] {
        assert!(normalize(&broken).is_err());
    }
}

#[test]
fn chaque_carte_de_la_ligue_a_un_id_splatnet() {
    let mut mapped: Vec<_> = (1..=40).filter_map(|n| stage(&B64.encode(format!("VsStage-{n}")))).collect();
    let mut known: Vec<_> = splat_core::splatoon::STAGES.iter().map(|s| s.id).collect();
    mapped.sort();
    known.sort();
    assert_eq!(mapped, known);
}

#[test]
fn version_et_hachages_du_script() {
    let expected = WebView { version: "10.0.0-01234567".into(), histories_hash: HISTORIES.into(), detail_hash: DETAIL.into() };
    assert_eq!(parse_web_view(&script()), Some(expected));
    assert_eq!(parse_web_view("autre chose"), None);
    assert_eq!(script_path(r#"<script defer src="/static/js/main.abc.js"></script>"#), Some("/static/js/main.abc.js"));
}

#[derive(Default)]
struct Fake {
    calls: Vec<String>,
    /// Chemin → statut et corps qui remplacent la réponse normale.
    overrides: HashMap<&'static str, (u16, Value)>,
}

type Shared = Arc<StdMutex<Fake>>;

async fn answer(State(fake): State<Shared>, uri: Uri, headers: HeaderMap, body: Bytes) -> (Code, String) {
    let path = uri.path().to_string();
    let header = |name: &str| headers.get(name).map(|v| v.to_str().unwrap().to_string()).unwrap_or_default();
    let body = String::from_utf8(body.to_vec()).unwrap();
    let json_body: Value = serde_json::from_str(&body).unwrap_or_default();
    let mut fake = fake.lock().unwrap();
    let hash = json_body.pointer("/extensions/persistedQuery/sha256Hash").and_then(Value::as_str);
    let call = match hash {
        Some(HISTORIES) => "liste".to_string(),
        Some(_) => format!("détail {}", json_body["variables"]["vsResultId"].as_str().unwrap()),
        None => path.clone(),
    };
    fake.calls.push(call);
    if let Some((status, body)) = fake.overrides.get(path.as_str()) {
        return (Code::from_u16(*status).unwrap(), body.to_string());
    }
    if path.starts_with("/nxapi/") && path != "/nxapi/config" {
        assert_eq!((header("authorization"), header("x-znca-version")), ("Bearer jeton-nxapi".into(), "3.6.0".into()));
        assert_eq!(
            (header("x-znca-client-version"), header("user-agent")),
            ("version-client".into(), "test/1 (+contact)".into())
        );
    }
    let answer = match path.as_str() {
        "/connect/1.0.0/api/token" => {
            assert_eq!(json_body["session_token"], "jeton-session");
            json!({ "access_token": "acces", "id_token": "identite" })
        }
        "/2.0.0/users/me" => json!({ "id": "na", "language": "fr-FR", "country": "FR" }),
        "/api/oauth/token" => {
            assert!(body.contains("client_id=id") && body.contains("client_secret=secret"), "{body}");
            json!({ "access_token": "jeton-nxapi", "token_type": "Bearer", "expires_in": 300 })
        }
        "/nxapi/config" => json!({ "nso_version": "3.6.0" }),
        // Le « chiffré » est l'étape en clair ; decrypt-response rend la réponse Coral correspondante.
        "/nxapi/f" => {
            assert_eq!(json_body["na_id"], "na");
            let expected = if json_body["hash_method"] == "1" { "identite" } else { "coral" };
            assert_eq!(json_body["token"], expected);
            json!({ "f": "f", "encrypted_token_request": B64.encode(format!("chiffre-{}", json_body["hash_method"])) })
        }
        "/v4/Account/Login" | "/v4/Game/GetWebServiceToken" => {
            assert!(body.starts_with("chiffre-"), "{body}");
            return (Code::OK, path);
        }
        "/nxapi/decrypt-response" => {
            let encrypted = decode_id(json_body["data"].as_str().unwrap()).unwrap();
            let result = if encrypted == "/v4/Account/Login" {
                json!({ "webApiServerCredential": { "accessToken": "coral" }, "user": { "id": 42 } })
            } else {
                json!({ "accessToken": "gtoken", "expiresIn": 23400 })
            };
            json!({ "status": 0, "result": result })
        }
        "/" => return (Code::OK, r#"<script src="/static/js/main.1.js"></script>"#.into()),
        "/static/js/main.1.js" => return (Code::OK, script()),
        "/api/bullet_tokens" => {
            assert!(header("cookie").contains("_gtoken=gtoken"));
            return (Code::CREATED, json!({ "bulletToken": "bullet" }).to_string());
        }
        "/api/graphql" => {
            assert_eq!((header("authorization"), header("x-web-view-ver")), ("Bearer bullet".into(), "10.0.0-01234567".into()));
            match json_body["variables"]["vsResultId"].as_str() {
                Some(id) => detail(id, "2027-01-06T20:05:00Z"),
                None => {
                    json!({ "data": { "privateBattleHistories": { "historyGroups": { "nodes": [{ "historyDetails": { "nodes": [
                    { "id": "récente", "playedTime": "2027-01-06T20:05:00Z" },
                    { "id": "ancienne", "playedTime": "2027-01-06T19:59:59Z" },
                ] } }] } } } })
                }
            }
        }
        other => panic!("appel inattendu : {other}"),
    };
    (Code::OK, answer.to_string())
}

async fn start() -> (NxapiClient, Shared) {
    let fake = Shared::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new().fallback(answer).with_state(fake.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let urls = Endpoints {
        accounts: base.clone(),
        accounts_api: base.clone(),
        coral: base.clone(),
        nxapi_auth: base.clone(),
        nxapi: format!("{base}/nxapi"),
        splatnet: base,
    };
    let credentials =
        NxapiCredentials { client_id: "id".into(), client_secret: "secret".into(), client_version: "version-client".into() };
    (NxapiClient::new(credentials, "test/1 (+contact)", urls).unwrap(), fake)
}

async fn fetch(client: &NxapiClient) -> Result<Vec<FetchedBattle>> {
    client.fetch_private_battles("jeton-session", "2027-01-06T20:00:00Z".parse().unwrap()).await
}

fn calls(fake: &Shared) -> Vec<String> {
    std::mem::take(&mut fake.lock().unwrap().calls)
}

#[tokio::test]
async fn parcours_complet_puis_jetons_et_details_reutilises() {
    let (client, fake) = start().await;
    let battles = fetch(&client).await.unwrap();
    assert_eq!(battles.iter().map(|b| b.battle.id.as_str()).collect::<Vec<_>>(), ["récente"]);
    assert_eq!(battles[0].raw, detail("récente", "2027-01-06T20:05:00Z"));
    let first = calls(&fake);
    assert_eq!(first.iter().filter(|c| *c == "/nxapi/f").count(), 2);
    assert_eq!(first[first.len() - 2..], ["liste", "détail récente"]);

    assert_eq!(fetch(&client).await.unwrap().len(), 1);
    assert_eq!(calls(&fake), ["liste"]);
}

#[tokio::test]
async fn bullet_expire_renouvele_sans_nouvelle_connexion() {
    let (client, fake) = start().await;
    fetch(&client).await.unwrap();
    calls(&fake);
    client.players.lock().await.get_mut("jeton-session").unwrap().bullet.as_mut().unwrap().expires_at = Timestamp::UNIX_EPOCH;
    fetch(&client).await.unwrap();
    assert_eq!(calls(&fake), ["/", "/static/js/main.1.js", "/api/bullet_tokens", "liste"]);
}

#[tokio::test]
async fn jeton_de_session_revoque() {
    let (client, fake) = start().await;
    fake.lock().unwrap().overrides.insert("/connect/1.0.0/api/token", (400, json!({ "error": "invalid_grant" })));
    assert_eq!(fetch(&client).await.unwrap_err(), FetchError::Revoked);
    assert_eq!(calls(&fake).len(), 1);
}

#[tokio::test]
async fn connexion_refusee_puis_differee_sans_fuite_de_jeton() {
    let (client, fake) = start().await;
    fake.lock().unwrap().overrides.insert("/nxapi/f", (429, json!({ "error": "rate_limit", "error_description": "identite" })));
    assert_eq!(fetch(&client).await.unwrap_err(), FetchError::Other("nxapi f : HTTP 429 (rate_limit)".into()));
    calls(&fake);
    assert!(fetch(&client).await.is_err());
    assert!(calls(&fake).is_empty(), "aucun appel pendant l'attente");
}

#[tokio::test]
async fn bullet_refuse_reconnexion_differee() {
    let (client, fake) = start().await;
    fake.lock().unwrap().overrides.insert("/api/graphql", (401, Value::Null));
    assert!(fetch(&client).await.is_err());
    calls(&fake);
    assert!(fetch(&client).await.is_err());
    assert!(calls(&fake).is_empty());
}

/// Pages publiques de SplatNet 3, sans compte ni jeton : `cargo test -p splat-worker -- --ignored`.
#[tokio::test]
#[ignore = "appelle le vrai SplatNet 3"]
async fn script_reel_encore_lisible() {
    let credentials = NxapiCredentials { client_id: "".into(), client_secret: "".into(), client_version: "".into() };
    let client = NxapiClient::new(credentials, "test", Endpoints::default()).unwrap();
    println!("{:?}", client.web_view().await.unwrap());
}
