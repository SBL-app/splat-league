//! Client SplatNet 3 réel : `session_token` → compte Nintendo → Coral (app Nintendo Switch Online) → SplatNet 3.
//!
//! Le jeton `f` et le chiffrement des échanges Coral viennent de nxapi-znca-api. Ses conditions d'utilisation
//! (https://github.com/samuelthomas2774/nxapi-znca-api/blob/docs/docs/public-api-terms.md) fixent quatre règles ici :
//! jetons gardés en mémoire pendant toute leur validité, un jeton nxapi-auth par joueur, une seule requête à la fois,
//! aucune nouvelle tentative automatique.
//!
//! Aucun jeton n'apparaît dans une erreur : seuls l'étape, le statut HTTP et le code d'erreur y figurent.

use std::collections::HashMap;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::{STANDARD as B64, STANDARD_NO_PAD};
use jiff::{SignedDuration, Timestamp};
use reqwest::{RequestBuilder, Response, StatusCode};
use serde_json::{Value, json};
use splat_core::Mode;
use splat_core::import::{ImportedBattle, ImportedPlayer};
use splat_db::import::FetchedBattle;
use tokio::sync::Mutex;

use crate::{FetchError, SplatNetClient};

/// Client OAuth de l'application Nintendo Switch Online et id de SplatNet 3 parmi ses services web.
const NSO_CLIENT_ID: &str = "71b963c1b7b6d119";
const SPLATNET3_ID: u64 = 4834290508791808;
const WEB_USER_AGENT: &str = "Mozilla/5.0 (Linux; Android 14; Pixel 7a) AppleWebKit/537.36 (KHTML, like Gecko) Version/4.0 Chrome/120.0.6099.230 Mobile Safari/537.36";

/// Durée du bulletToken : l'API ne la donne pas, 2 h constatées par les outils existants. Marge de 5 min.
const BULLET_TTL: SignedDuration = SignedDuration::from_mins(115);
/// Attente après une connexion échouée : à chaque cycle, on dépasserait la limite de nxapi (10 connexions/h/joueur).
const LOGIN_BACKOFF: SignedDuration = SignedDuration::from_mins(15);

type Result<T, E = FetchError> = std::result::Result<T, E>;

/// Hôtes appelés ; remplacés par un serveur local dans les tests.
#[derive(Debug, Clone)]
pub struct Endpoints {
    pub accounts: String,
    pub accounts_api: String,
    pub coral: String,
    pub nxapi_auth: String,
    pub nxapi: String,
    pub splatnet: String,
}

impl Default for Endpoints {
    fn default() -> Self {
        Endpoints {
            accounts: "https://accounts.nintendo.com".into(),
            accounts_api: "https://api.accounts.nintendo.com".into(),
            coral: "https://api-lp1.znc.srv.nintendo.net".into(),
            nxapi_auth: "https://nxapi-auth.fancy.org.uk".into(),
            nxapi: "https://nxapi-znca-api.fancy.org.uk/api/znca".into(),
            splatnet: "https://api.lp1.av5ja.srv.nintendo.net".into(),
        }
    }
}

/// Client enregistré auprès de nxapi-auth.
#[derive(Clone)]
pub struct NxapiCredentials {
    pub client_id: String,
    pub client_secret: String,
    /// `X-znca-Client-Version`, délivrée par nxapi-auth ; atteste une compatibilité vérifiée, jamais calculée.
    pub client_version: String,
}

pub struct NxapiClient {
    http: reqwest::Client,
    urls: Endpoints,
    credentials: NxapiCredentials,
    /// Par `session_token`, en mémoire seulement. Verrou tenu pendant toute la récupération : une requête à la fois.
    players: Mutex<HashMap<String, Player>>,
}

#[derive(Default)]
struct Player {
    web_service: Option<WebService>,
    bullet: Option<Bullet>,
    retry_at: Option<Timestamp>,
    /// Détails déjà lus (une partie terminée ne change plus) ; `None` : partie non exploitable.
    battles: HashMap<String, Option<FetchedBattle>>,
}

impl Player {
    fn is_stale(&self, now: Timestamp) -> bool {
        self.web_service.as_ref().is_none_or(|w| w.expires_at <= now)
            && self.bullet.as_ref().is_none_or(|b| b.expires_at <= now)
            && self.retry_at.is_none_or(|t| t <= now)
    }
}

/// Jeton web de SplatNet 3 (« gtoken »).
#[derive(Clone)]
struct WebService {
    token: String,
    expires_at: Timestamp,
    language: String,
    country: String,
}

#[derive(Clone)]
struct Bullet {
    token: String,
    expires_at: Timestamp,
    gtoken: String,
    language: String,
    web_view: WebView,
}

/// Version de SplatNet 3 et hachages de ses requêtes GraphQL, lus dans son propre script : ils changent à chaque mise à jour.
#[derive(Debug, Clone, PartialEq, Eq)]
struct WebView {
    version: String,
    histories_hash: String,
    detail_hash: String,
}

impl SplatNetClient for NxapiClient {
    async fn fetch_private_battles(&self, session_token: &str, since: Timestamp) -> Result<Vec<FetchedBattle>> {
        let now = Timestamp::now();
        let mut players = self.players.lock().await;
        players.retain(|_, p| !p.is_stale(now));
        let player = players.entry(session_token.to_string()).or_default();
        if player.retry_at.is_some_and(|t| t > now) {
            return Err(FetchError::Other("connexion récemment refusée, nouvel essai différé".into()));
        }
        player.retry_at = None;

        if player.bullet.as_ref().is_none_or(|b| b.expires_at <= now) {
            // Posé avant l'essai : vaut aussi si la tâche est interrompue.
            player.retry_at = Some(now + LOGIN_BACKOFF);
            let web_service = match player.web_service.take().filter(|w| w.expires_at > now) {
                Some(w) => w,
                None => self.login(session_token, now).await?,
            };
            player.bullet = Some(self.bullet(&web_service, now).await?);
            player.web_service = Some(web_service);
            player.retry_at = None;
        }
        let bullet = player.bullet.clone().expect("obtenu ci-dessus");
        let result = self.battles_since(&bullet, since, &mut player.battles).await;
        if let Err(GraphQlError::Unauthorized) = result {
            // Jeton refusé avant l'heure : on repart d'une connexion complète, plus tard.
            *player = Player {
                retry_at: Some(now + LOGIN_BACKOFF),
                battles: std::mem::take(&mut player.battles),
                ..Default::default()
            };
        }
        Ok(result?)
    }
}

enum GraphQlError {
    Unauthorized,
    Fetch(FetchError),
}

impl From<FetchError> for GraphQlError {
    fn from(e: FetchError) -> Self {
        GraphQlError::Fetch(e)
    }
}

impl From<GraphQlError> for FetchError {
    fn from(e: GraphQlError) -> Self {
        match e {
            GraphQlError::Unauthorized => FetchError::Other("SplatNet 3 : jeton refusé".into()),
            GraphQlError::Fetch(e) => e,
        }
    }
}

impl NxapiClient {
    /// `user_agent` : `projet/version (+contact)`, exigé par nxapi.
    pub fn new(credentials: NxapiCredentials, user_agent: &str, urls: Endpoints) -> reqwest::Result<Self> {
        let http = reqwest::Client::builder().user_agent(user_agent).timeout(Duration::from_secs(30)).build()?;
        Ok(NxapiClient { http, urls, credentials, players: Mutex::default() })
    }

    /// `session_token` → jeton web de SplatNet 3.
    async fn login(&self, session_token: &str, now: Timestamp) -> Result<WebService> {
        let request = self
            .http
            .post(format!("{}/connect/1.0.0/api/token", self.urls.accounts))
            .header("User-Agent", "Dalvik/2.1.0 (Linux; U; Android 14; Pixel 7a Build/UQ1A.240105.004)")
            .json(&json!({
                "client_id": NSO_CLIENT_ID,
                "session_token": session_token,
                "grant_type": "urn:ietf:params:oauth:grant-type:jwt-bearer-session-token",
            }));
        let response = send("compte Nintendo", request).await?;
        let status = response.status();
        let account: Value = response.json().await.unwrap_or_default();
        if account["error"] == "invalid_grant" {
            return Err(FetchError::Revoked);
        }
        if !status.is_success() {
            return Err(http_error("compte Nintendo", status, &account));
        }

        let request = self
            .http
            .get(format!("{}/2.0.0/users/me", self.urls.accounts_api))
            .header("User-Agent", "NASDKAPI; Android")
            .bearer_auth(text(&account, "/access_token")?);
        let user = json_of("profil Nintendo", request).await?;
        let (na_id, language, country) = (text(&user, "/id")?, text(&user, "/language")?, text(&user, "/country")?);

        let request = self.http.post(format!("{}/api/oauth/token", self.urls.nxapi_auth)).form(&[
            ("grant_type", "client_credentials"),
            ("client_id", &self.credentials.client_id),
            ("client_secret", &self.credentials.client_secret),
            ("scope", "ca:gf ca:er ca:dr"),
        ]);
        let auth = json_of("nxapi-auth", request).await?;
        let config = json_of("nxapi config", self.http.get(format!("{}/config", self.urls.nxapi))).await?;
        let nxapi = Nxapi { client: self, token: text(&auth, "/access_token")?, app_version: text(&config, "/nso_version")? };

        let id_token = text(&account, "/id_token")?;
        let login = nxapi
            .coral(
                "/v4/Account/Login",
                None,
                json!({ "hash_method": "1", "token": id_token, "na_id": na_id }),
                json!({ "naIdToken": id_token, "language": language, "timestamp": 0, "requestId": "", "f": "" }),
            )
            .await?;
        let coral_token = text(&login, "/webApiServerCredential/accessToken")?;
        let coral_user = login["user"]["id"].as_u64().ok_or_else(|| missing("/user/id"))?;
        let service = nxapi
            .coral(
                "/v4/Game/GetWebServiceToken",
                Some(coral_token),
                json!({ "hash_method": "2", "token": coral_token, "na_id": na_id, "coral_user_id": coral_user.to_string() }),
                json!({ "id": SPLATNET3_ID, "registrationToken": "", "timestamp": 0, "requestId": "", "f": "" }),
            )
            .await?;
        let lifetime = service["expiresIn"].as_i64().ok_or_else(|| missing("/expiresIn"))?;
        Ok(WebService {
            token: text(&service, "/accessToken")?.into(),
            // Marge de 5 min : le jeton doit encore servir juste après.
            expires_at: now + SignedDuration::from_secs(lifetime.clamp(0, 86_400)) - SignedDuration::from_mins(5),
            language: language.into(),
            country: country.into(),
        })
    }

    async fn bullet(&self, w: &WebService, now: Timestamp) -> Result<Bullet> {
        let web_view = self.web_view().await?;
        let request = self
            .http
            .post(format!("{}/api/bullet_tokens", self.urls.splatnet))
            .header("User-Agent", WEB_USER_AGENT)
            .header("Content-Type", "application/json")
            .header("Accept-Language", &w.language)
            .header("X-Web-View-Ver", &web_view.version)
            .header("X-NACOUNTRY", &w.country)
            .header("X-Requested-With", "com.nintendo.znca")
            .header("Origin", &self.urls.splatnet)
            .header("Cookie", format!("_gtoken={}; _dnt=1", w.token))
            .body("");
        let response = send("SplatNet 3 bullet_tokens", request).await?;
        if response.status() == StatusCode::NO_CONTENT {
            return Err(FetchError::Other("SplatNet 3 : ce compte n'a jamais joué en ligne à Splatoon 3".into()));
        }
        let body = checked_json("SplatNet 3 bullet_tokens", response).await?;
        Ok(Bullet {
            token: text(&body, "/bulletToken")?.into(),
            expires_at: now + BULLET_TTL,
            gtoken: w.token.clone(),
            language: w.language.clone(),
            web_view,
        })
    }

    async fn web_view(&self) -> Result<WebView> {
        let page = |path: &str| self.http.get(format!("{}{path}", self.urls.splatnet)).header("User-Agent", WEB_USER_AGENT);
        let html = text_of("page de SplatNet 3", page("/")).await?;
        let script = script_path(&html).ok_or_else(|| FetchError::Other("SplatNet 3 : script principal introuvable".into()))?;
        let js = text_of("script de SplatNet 3", page(script)).await?;
        parse_web_view(&js)
            .ok_or_else(|| FetchError::Other("SplatNet 3 : version ou requêtes introuvables dans le script".into()))
    }

    async fn graphql(&self, b: &Bullet, hash: &str, variables: Value) -> Result<Value, GraphQlError> {
        let request = self
            .http
            .post(format!("{}/api/graphql", self.urls.splatnet))
            .header("User-Agent", WEB_USER_AGENT)
            .header("Accept-Language", &b.language)
            .header("X-Web-View-Ver", &b.web_view.version)
            .header("X-Requested-With", "com.nintendo.znca")
            .header("Origin", &self.urls.splatnet)
            .header("Cookie", format!("_gtoken={}; _dnt=1", b.gtoken))
            .bearer_auth(&b.token)
            .json(&json!({ "variables": variables, "extensions": { "persistedQuery": { "version": 1, "sha256Hash": hash } } }));
        let response = send("SplatNet 3 graphql", request).await?;
        if response.status() == StatusCode::UNAUTHORIZED {
            return Err(GraphQlError::Unauthorized);
        }
        let body = checked_json("SplatNet 3 graphql", response).await?;
        if body["errors"].as_array().is_some_and(|e| !e.is_empty()) {
            return Err(FetchError::Other("SplatNet 3 graphql : la réponse contient des erreurs".into()).into());
        }
        Ok(body)
    }

    async fn battles_since(
        &self,
        bullet: &Bullet,
        since: Timestamp,
        seen: &mut HashMap<String, Option<FetchedBattle>>,
    ) -> Result<Vec<FetchedBattle>, GraphQlError> {
        let histories = self.graphql(bullet, &bullet.web_view.histories_hash, json!({})).await?;
        let mut out = Vec::new();
        for id in ids_since(&histories, since)? {
            if !seen.contains_key(&id) {
                let detail = self.graphql(bullet, &bullet.web_view.detail_hash, json!({ "vsResultId": id })).await?;
                let battle = normalize(&detail)?;
                if battle.is_none() {
                    tracing::info!("Partie privée ignorée : sans vainqueur, à plus de deux équipes, ou mode ou carte inconnus.");
                }
                seen.insert(id.clone(), battle.map(|battle| FetchedBattle { battle, raw: detail }));
            }
            out.extend(seen[&id].clone());
        }
        Ok(out)
    }
}

/// nxapi-znca-api pour une connexion : jeton propre au joueur, version de l'app prise en charge.
struct Nxapi<'a> {
    client: &'a NxapiClient,
    token: &'a str,
    app_version: &'a str,
}

impl Nxapi<'_> {
    fn post(&self, path: &str, accept: &str, body: &Value) -> RequestBuilder {
        self.client
            .http
            .post(format!("{}/{path}", self.client.urls.nxapi))
            .bearer_auth(self.token)
            .header("Accept", accept)
            .header("X-znca-Platform", "Android")
            .header("X-znca-Version", self.app_version)
            .header("X-znca-Client-Version", &self.client.credentials.client_version)
            .json(body)
    }

    /// Appel Coral signé et chiffré par nxapi (qui remplit `f`, `requestId` et `timestamp`) ; renvoie `result`.
    async fn coral(&self, path: &str, bearer: Option<&str>, mut f_request: Value, parameter: Value) -> Result<Value> {
        let url = format!("{}{path}", self.client.urls.coral);
        f_request["encrypt_token_request"] = json!({ "url": url, "parameter": parameter });
        let f = json_of("nxapi f", self.post("f", "application/json", &f_request)).await?;
        let body = decode_base64(text(&f, "/encrypted_token_request")?).ok_or_else(|| missing("/encrypted_token_request"))?;

        let mut request = self
            .client
            .http
            .post(&url)
            .header("User-Agent", format!("com.nintendo.znca/{}(Android/14)", self.app_version))
            .header("Content-Type", "application/octet-stream")
            .header("Accept", "application/octet-stream,application/json")
            .header("X-Platform", "Android")
            .header("X-ProductVersion", self.app_version)
            .body(body);
        if let Some(token) = bearer {
            request = request.bearer_auth(token);
        }
        let response = send("Coral", request).await?;
        if !response.status().is_success() {
            return Err(http_error("Coral", response.status(), &Value::Null));
        }
        let encrypted = response.bytes().await.map_err(|e| network("Coral", e))?;
        let decrypted = text_of(
            "nxapi decrypt-response",
            self.post("decrypt-response", "text/plain", &json!({ "data": B64.encode(&encrypted) })),
        )
        .await?;
        let mut answer: Value =
            serde_json::from_str(&decrypted).map_err(|_| FetchError::Other("Coral : réponse illisible".into()))?;
        if answer["status"] != 0 {
            return Err(FetchError::Other(format!("Coral {path} : statut {}", answer["status"])));
        }
        Ok(answer["result"].take())
    }
}

// --- Lecture des réponses (sans réseau) ---

/// Ids des parties jouées depuis `since`, dans la liste des parties privées.
fn ids_since(histories: &Value, since: Timestamp) -> Result<Vec<String>> {
    let groups = array(histories, "/data/privateBattleHistories/historyGroups/nodes")?;
    let mut ids = Vec::new();
    for group in groups {
        for battle in array(group, "/historyDetails/nodes")? {
            if timestamp(battle, "/playedTime")? >= since {
                ids.push(text(battle, "/id")?.to_string());
            }
        }
    }
    Ok(ids)
}

/// Détail SplatNet → partie normalisée. `None` : partie que la ligue ne compte pas (sans vainqueur, à plus de deux
/// équipes, mode ou carte inconnus). Erreur : format inattendu, donc API modifiée.
fn normalize(detail: &Value) -> Result<Option<ImportedBattle>> {
    let battle =
        detail.pointer("/data/vsHistoryDetail").filter(|b| !b.is_null()).ok_or_else(|| missing("/data/vsHistoryDetail"))?;
    let (Some(mode), Some(stage)) = (mode(text(battle, "/vsRule/rule")?), stage(text(battle, "/vsStage/id")?)) else {
        return Ok(None);
    };
    let [other] = array(battle, "/otherTeams")?.as_slice() else { return Ok(None) };
    let mine = &battle["myTeam"];
    let winner = match (text(mine, "/judgement")?, text(other, "/judgement")?) {
        ("WIN", _) => 0,
        (_, "WIN") => 1,
        _ => return Ok(None),
    };
    Ok(Some(ImportedBattle {
        id: text(battle, "/id")?.into(),
        played_at: timestamp(battle, "/playedTime")?,
        mode,
        stage: stage.into(),
        teams: [players(mine)?, players(other)?],
        winner,
    }))
}

fn players(team: &Value) -> Result<Vec<ImportedPlayer>> {
    array(team, "/players")?
        .iter()
        .map(|p| {
            // `VsPlayer-u-<joueur lié>:<mode>:<date>_<uuid>:u-<joueur>` en base64 : seul le dernier segment est stable.
            let id = decode_id(text(p, "/id")?);
            let npln_id = id.as_deref().and_then(|id| id.rsplit_once(":u-")).map(|(_, npln)| npln).filter(|n| !n.is_empty());
            Ok(ImportedPlayer {
                npln_id: npln_id.ok_or_else(|| FetchError::Other("SplatNet 3 : id de joueur de forme inattendue".into()))?.into(),
                name: format!("{}#{}", text(p, "/name")?, text(p, "/nameId")?),
            })
        })
        .collect()
}

fn mode(rule: &str) -> Option<Mode> {
    Some(match rule {
        "TURF_WAR" => Mode::TW,
        "AREA" => Mode::SZ,
        "LOFT" => Mode::TC,
        "GOAL" => Mode::RM,
        "CLAM" => Mode::CB,
        _ => return None,
    })
}

/// Id SplatNet (`VsStage-<n>` en base64) → carte de `splat_core::STAGES`. Absente : 25 (Grand Splatlands Bowl).
fn stage(id: &str) -> Option<&'static str> {
    Some(match decode_id(id)?.strip_prefix("VsStage-")?.parse().ok()? {
        1 => "scorch-gorge",
        2 => "eeltail-alley",
        3 => "hagglefish-market",
        4 => "undertow-spillway",
        5 => "umami-ruins",
        6 => "mincemeat-metalworks",
        7 => "brinewater-springs",
        8 => "barnacle-and-dime",
        9 => "flounder-heights",
        10 => "hammerhead-bridge",
        11 => "museum-d-alfonsino",
        12 => "mahi-mahi-resort",
        13 => "inkblot-art-academy",
        14 => "sturgeon-shipyard",
        15 => "makomart",
        16 => "wahoo-world",
        17 => "humpback-pump-track",
        18 => "manta-maria",
        19 => "crableg-capital",
        20 => "shipshape-cargo-co",
        21 => "robo-rom-en",
        22 => "bluefin-depot",
        23 => "marlin-airport",
        24 => "lemuria-hub",
        26 => "urchin-underpass",
        _ => return None::<&str>,
    })
}

fn script_path(html: &str) -> Option<&str> {
    let start = html.find("/static/js/main.")?;
    html[start..].split(['"', '\'']).next()
}

/// Version (`x.y.z-<8 premiers caractères de la révision>`) et hachages, dans le script minifié.
fn parse_web_view(js: &str) -> Option<WebView> {
    let is_hex = |s: &str, len| s.len() == len && s.bytes().all(|b| b.is_ascii_hexdigit());
    let (before, after) = js.split_once("revision_info_not_set")?;
    let revision = before.rsplit('"').take(10).find(|s| is_hex(s, 40))?;
    let version = after
        .split('`')
        .take(6)
        .filter_map(|s| s.split_once("-${"))
        .map(|(v, _)| v)
        .find(|v| v.split('.').count() == 3 && v.split('.').all(|n| n.parse::<u32>().is_ok()))?;
    let hash = |name: &str| {
        let (before, _) = js.split_once(&format!("metadata:{{}},name:\"{name}\""))?;
        before.rsplit('"').nth(1).filter(|s| is_hex(s, 64)).map(String::from)
    };
    Some(WebView {
        version: format!("{version}-{}", &revision[..8]),
        histories_hash: hash("PrivateBattleHistoriesQuery")?,
        detail_hash: hash("VsHistoryDetailQuery")?,
    })
}

/// Base64 standard ou « url », avec ou sans remplissage : nxapi n'en garantit aucun.
fn decode_base64(s: &str) -> Option<Vec<u8>> {
    STANDARD_NO_PAD.decode(s.trim_end_matches('=').replace('-', "+").replace('_', "/")).ok()
}

fn decode_id(id: &str) -> Option<String> {
    String::from_utf8(decode_base64(id)?).ok()
}

fn missing(path: &str) -> FetchError {
    FetchError::Other(format!("réponse inattendue : champ {path} absent ou invalide"))
}

fn text<'a>(v: &'a Value, path: &str) -> Result<&'a str> {
    v.pointer(path).and_then(Value::as_str).ok_or_else(|| missing(path))
}

fn array<'a>(v: &'a Value, path: &str) -> Result<&'a Vec<Value>> {
    v.pointer(path).and_then(Value::as_array).ok_or_else(|| missing(path))
}

fn timestamp(v: &Value, path: &str) -> Result<Timestamp> {
    text(v, path)?.parse().map_err(|_| missing(path))
}

// --- HTTP ---

fn network(step: &str, e: reqwest::Error) -> FetchError {
    FetchError::Other(format!("{step} : {}", e.without_url()))
}

/// Le corps n'est jamais recopié : seul son code d'erreur (`error`, `errorCode`) l'est.
fn http_error(step: &str, status: StatusCode, body: &Value) -> FetchError {
    let code = body["error"].as_str().or(body["errorCode"].as_str()).unwrap_or("sans code");
    FetchError::Other(format!("{step} : HTTP {} ({code})", status.as_u16()))
}

async fn send(step: &str, request: RequestBuilder) -> Result<Response> {
    request.send().await.map_err(|e| network(step, e))
}

async fn checked(step: &str, response: Response) -> Result<Response> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    Err(http_error(step, status, &response.json().await.unwrap_or_default()))
}

async fn checked_json(step: &str, response: Response) -> Result<Value> {
    checked(step, response).await?.json().await.map_err(|e| network(step, e))
}

async fn json_of(step: &str, request: RequestBuilder) -> Result<Value> {
    checked_json(step, send(step, request).await?).await
}

async fn text_of(step: &str, request: RequestBuilder) -> Result<String> {
    checked(step, send(step, request).await?).await?.text().await.map_err(|e| network(step, e))
}

#[cfg(test)]
mod tests;
