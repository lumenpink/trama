//! Bearer IndieAuth nas rotas de API (#31, SPEC-015): a régua de
//! autenticação e escopo (`trama_server::authorize_api`) provada
//! sobre rotas-sonda — não existe rota de API de operação no
//! servidor ainda (criar post, upload e leitura de reações são só
//! do painel), então as sondas consomem a guarda real, com banco e
//! cofre reais, uma por escopo canônico. Token IndieAuth e token
//! de API passam pela mesma régua: escopo certo passa, escopo
//! errado é 403, inválido ou revogado é 401.

use std::sync::Arc;

use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use axum::Router;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use trama_server::{
    authorize_api, AppState, GuardedFetcher, SCOPE_MEDIA_UPLOAD, SCOPE_POST_WRITE,
    SCOPE_REACTIONS_READ,
};
use trama_storage_sqlite::{ActorProfile, SqliteStore};

const NOW: &str = "2026-12-14T12:00:00Z";
const BASE: &str = "https://lumen.pink";
const CLIENT: &str = "https://cliente.exemplo/";

fn profile() -> ActorProfile {
    ActorProfile {
        handle: "lumen".into(),
        display_name: Some("Lumen".into()),
        summary: None,
        avatar_url: None,
        base_url: BASE.into(),
        ap_actor_uri: None,
        ap_public_key_pem: None,
        ap_key_id: None,
        ap_key_algorithm: None,
        extensions: serde_json::json!({}),
        updated_at: NOW.into(),
    }
}

fn store() -> SqliteStore {
    let store = SqliteStore::open_in_memory().unwrap();
    store.save_actor_profile(&profile()).unwrap();
    store
}

fn indieauth_token(store: &SqliteStore, scopes: &[&str]) -> trama_identity::CreatedToken {
    trama_identity::create_indieauth_token(
        store,
        CLIENT,
        scopes.iter().map(|scope| scope.to_string()).collect(),
        NOW,
    )
    .unwrap()
}

fn api_token(store: &SqliteStore, scopes: &[&str]) -> trama_identity::CreatedToken {
    trama_identity::create_api_token(
        store,
        "sonda",
        scopes.iter().map(|scope| scope.to_string()).collect(),
        NOW,
    )
    .unwrap()
}

// ---- Rotas-sonda: uma por escopo canônico, todas sobre a guarda ---------

async fn probe(state: Arc<AppState>, headers: HeaderMap, scope: &str) -> Response {
    match authorize_api(&state, &headers, scope) {
        Ok(info) => Json(serde_json::json!({
            "origin": info.origin,
            "client_id": info.client_id,
            "scope": info.scopes,
        }))
        .into_response(),
        Err(response) => response,
    }
}

async fn probe_posts(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    probe(state, headers, SCOPE_POST_WRITE).await
}

async fn probe_media(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    probe(state, headers, SCOPE_MEDIA_UPLOAD).await
}

async fn probe_reactions(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    probe(state, headers, SCOPE_REACTIONS_READ).await
}

async fn serve(store: SqliteStore) -> std::net::SocketAddr {
    let state = Arc::new(AppState {
        store,
        fetcher: GuardedFetcher::new(),
        spawn_worker: false,
        signer: None,
        admin: None,
        media: None,
    });
    let app = Router::new()
        .route("/probe/posts", post(probe_posts))
        .route("/probe/media", post(probe_media))
        .route("/probe/reactions", get(probe_reactions))
        .with_state(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    addr
}

// ---- Cliente HTTP cru (mesmo padrão dos testes do #29/#30) --------------

struct HttpResult {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl HttpResult {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
    fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.body)
            .unwrap_or_else(|_| panic!("corpo não é JSON: {}", self.body))
    }
}

async fn request(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    authorization: Option<&str>,
) -> HttpResult {
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let mut raw_request =
        format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n");
    if let Some(value) = authorization {
        raw_request.push_str(&format!("Authorization: {value}\r\n"));
    }
    raw_request.push_str("\r\n");
    stream.write_all(raw_request.as_bytes()).await.unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).await.unwrap();
    let (head, body) = raw.split_once("\r\n\r\n").unwrap_or((&raw, ""));
    let status: u16 = head
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .unwrap_or(0);
    let headers = head
        .lines()
        .skip(1)
        .filter_map(|line| {
            line.split_once(':')
                .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        })
        .collect();
    HttpResult {
        status,
        headers,
        body: body.to_string(),
    }
}

fn bearer(token: &str) -> String {
    format!("Bearer {token}")
}

// ---- A régua ------------------------------------------------------------

#[tokio::test]
async fn indieauth_com_escopo_certo_passa_e_entrega_a_identidade() {
    let store = store();
    let created = indieauth_token(&store, &["post:write"]);
    let addr = serve(store).await;

    let result = request(addr, "POST", "/probe/posts", Some(&bearer(&created.token))).await;
    assert_eq!(result.status, 200, "{}", result.body);
    let json = result.json();
    assert_eq!(json["origin"], "indieauth");
    assert_eq!(json["client_id"], CLIENT);
    assert_eq!(json["scope"], serde_json::json!(["post:write"]));
}

#[tokio::test]
async fn indieauth_sem_o_escopo_da_operacao_recebe_403() {
    let store = store();
    let created = indieauth_token(&store, &["media:upload"]);
    let addr = serve(store).await;

    let result = request(addr, "POST", "/probe/posts", Some(&bearer(&created.token))).await;
    assert_eq!(result.status, 403, "{}", result.body);
    let json = result.json();
    assert_eq!(json["error"], "insufficient_scope");
    assert_eq!(json["scope"], "post:write");
    let challenge = result.header("www-authenticate").unwrap_or_default();
    assert!(
        challenge.contains("insufficient_scope"),
        "WWW-Authenticate sem o erro: {challenge}"
    );
}

#[tokio::test]
async fn indieauth_revogado_recebe_401() {
    let store = store();
    let created = indieauth_token(&store, &["post:write"]);
    assert!(trama_identity::revoke_api_token(&store, &created.id, NOW).unwrap());
    let addr = serve(store).await;

    let result = request(addr, "POST", "/probe/posts", Some(&bearer(&created.token))).await;
    assert_eq!(result.status, 401, "{}", result.body);
    assert_eq!(result.json()["error"], "invalid_token");
}

#[tokio::test]
async fn ausente_malformado_e_desconhecido_recebem_401() {
    let store = store();
    let addr = serve(store).await;

    let sem_header = request(addr, "POST", "/probe/posts", None).await;
    assert_eq!(sem_header.status, 401, "{}", sem_header.body);

    let esquema_errado = request(addr, "POST", "/probe/posts", Some("Basic abc")).await;
    assert_eq!(esquema_errado.status, 401, "{}", esquema_errado.body);

    let desconhecido = request(
        addr,
        "POST",
        "/probe/posts",
        Some(&bearer("trama_token-que-nao-existe")),
    )
    .await;
    assert_eq!(desconhecido.status, 401, "{}", desconhecido.body);
    assert_eq!(desconhecido.json()["error"], "invalid_token");
}

#[tokio::test]
async fn token_de_api_passa_pela_mesma_regua() {
    let store = store();
    let com_escopo = api_token(&store, &["post:write"]);
    let sem_escopo = api_token(&store, &["reactions:read"]);
    let addr = serve(store).await;

    let ok = request(
        addr,
        "POST",
        "/probe/posts",
        Some(&bearer(&com_escopo.token)),
    )
    .await;
    assert_eq!(ok.status, 200, "{}", ok.body);
    let json = ok.json();
    assert_eq!(json["origin"], "api");
    assert!(json["client_id"].is_null(), "token de API não tem cliente");

    let negado = request(
        addr,
        "POST",
        "/probe/posts",
        Some(&bearer(&sem_escopo.token)),
    )
    .await;
    assert_eq!(negado.status, 403, "{}", negado.body);
    assert_eq!(negado.json()["error"], "insufficient_scope");
}

#[tokio::test]
async fn cada_escopo_canonico_guarda_a_sua_operacao() {
    let store = store();
    let midia = indieauth_token(&store, &["media:upload"]);
    let reacoes = indieauth_token(&store, &["reactions:read"]);
    let addr = serve(store).await;

    let upload = request(addr, "POST", "/probe/media", Some(&bearer(&midia.token))).await;
    assert_eq!(upload.status, 200, "{}", upload.body);
    let upload_em_posts = request(addr, "POST", "/probe/posts", Some(&bearer(&midia.token))).await;
    assert_eq!(upload_em_posts.status, 403, "{}", upload_em_posts.body);

    let caixa = request(
        addr,
        "GET",
        "/probe/reactions",
        Some(&bearer(&reacoes.token)),
    )
    .await;
    assert_eq!(caixa.status, 200, "{}", caixa.body);
    let caixa_em_midia = request(addr, "POST", "/probe/media", Some(&bearer(&reacoes.token))).await;
    assert_eq!(caixa_em_midia.status, 403, "{}", caixa_em_midia.body);
}
