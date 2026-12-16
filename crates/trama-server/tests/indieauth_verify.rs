//! Verificação de código IndieAuth no authorization endpoint (#60,
//! SPEC-024): a perna de autenticação do IndieAuth. O cliente sem
//! escopos (webmention.rocks, IndieLogin) verifica o código com um
//! POST ao próprio `/auth/authorize`, sem sessão, esperando JSON só
//! com `me` — nenhum access token nasce aqui. Erros no formato OAuth
//! do token endpoint, um erro só para qualquer desencontro.

use axum::response::Html;
use axum::Router;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use trama_identity::SessionSigner;
use trama_server::GuardedFetcher;
use trama_storage_sqlite::{ActorProfile, SqliteStore};

const NOW: &str = "2026-12-14T12:00:00Z";
const PASSWORD: &str = "senha-forte-123";
const BASE: &str = "https://lumen.pink";
const ME: &str = "https://lumen.pink/";
// Par verificador/desafio do vetor de teste do RFC 7636 (apêndice B).
const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";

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

fn store_with_password() -> SqliteStore {
    let store = SqliteStore::open_in_memory().unwrap();
    store.save_actor_profile(&profile()).unwrap();
    trama_identity::set_initial_password(&store, PASSWORD, NOW).unwrap();
    store
}

fn session_signer() -> SessionSigner {
    SessionSigner::from_secret(vec![9u8; 32]).unwrap()
}

// ---- Fixture: a página do cliente IndieAuth -------------------------------

async fn client_home() -> Html<String> {
    Html("<html><body><h1>Cliente</h1></body></html>".to_string())
}

async fn serve_client() -> std::net::SocketAddr {
    let app = Router::new().route("/", axum::routing::get(client_home));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    addr
}

async fn serve_trama(
    store: SqliteStore,
    client_addr: std::net::SocketAddr,
) -> (SqliteStore, std::net::SocketAddr) {
    let router = trama_server::router_with_admin(
        store.clone(),
        GuardedFetcher::for_tests([client_addr]),
        false,
        None,
        Some(session_signer()),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    (store, addr)
}

// ---- Cliente HTTP cru (mesmo padrão dos testes do #29/#30) -----------------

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
    fn cookie(&self, name: &str) -> Option<String> {
        self.headers
            .iter()
            .filter(|(key, _)| key.eq_ignore_ascii_case("set-cookie"))
            .find_map(|(_, value)| {
                value
                    .split(';')
                    .next()
                    .and_then(|pair| pair.strip_prefix(&format!("{name}=")))
                    .map(str::to_string)
            })
    }
    fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.body)
            .unwrap_or_else(|_| panic!("corpo não é JSON: {}", self.body))
    }
}

fn urlencode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn form_body(fields: &[(&str, &str)]) -> String {
    fields
        .iter()
        .map(|(key, value)| format!("{}={}", urlencode(key), urlencode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

async fn request(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> HttpResult {
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let mut raw_request =
        format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n");
    for (name, value) in headers {
        raw_request.push_str(&format!("{name}: {value}\r\n"));
    }
    if let Some(body) = body {
        raw_request.push_str("Content-Type: application/x-www-form-urlencoded\r\n");
        raw_request.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    raw_request.push_str("\r\n");
    if let Some(body) = body {
        raw_request.push_str(body);
    }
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

fn hidden_value(html: &str, name: &str) -> Option<String> {
    let marker = format!("name=\"{name}\" value=\"");
    let start = html.find(&marker)? + marker.len();
    let end = html[start..].find('"')? + start;
    Some(html[start..end].replace("&amp;", "&"))
}

async fn login(addr: std::net::SocketAddr) -> String {
    let page = request(addr, "GET", "/admin/login", &[], None).await;
    assert_eq!(page.status, 200, "{}", page.body);
    let csrf = hidden_value(&page.body, "csrf").expect("csrf no login");
    let csrf_cookie = page.cookie("trama_csrf").expect("cookie csrf");
    let cookie = format!("trama_csrf={csrf_cookie}");
    let result = request(
        addr,
        "POST",
        "/admin/login",
        &[("Cookie", &cookie)],
        Some(&form_body(&[("password", PASSWORD), ("csrf", &csrf)])),
    )
    .await;
    assert_eq!(result.status, 303, "{}", result.body);
    let session = result.cookie("trama_session").expect("cookie de sessão");
    format!("trama_session={session}")
}

fn code_from_location(location: &str) -> String {
    let query = location.split_once('?').expect("redirect sem query").1;
    for pair in query.split('&') {
        if let Some(code) = pair.strip_prefix("code=") {
            return code.to_string();
        }
    }
    panic!("sem code em {location}");
}

/// Fluxo do #29 até o código: login, consentimento, aprovação com os
/// escopos dados. Devolve o código emitido no redirect. É também a
/// prova de que o POST da decisão segue intacto ao lado da
/// verificação nova.
async fn consent_code(
    addr: std::net::SocketAddr,
    client_id: &str,
    redirect_uri: &str,
    scopes: &[&str],
) -> String {
    let cookie = login(addr).await;
    let mut params: Vec<(&str, &str)> = vec![
        ("response_type", "code"),
        ("client_id", client_id),
        ("redirect_uri", redirect_uri),
        ("state", "estado1"),
        ("code_challenge", CHALLENGE),
        ("code_challenge_method", "S256"),
    ];
    let scope_joined = scopes.join(" ");
    if !scopes.is_empty() {
        params.push(("scope", &scope_joined));
    }
    let path = format!("/auth/authorize?{}", form_body(&params));
    let consent = request(addr, "GET", &path, &[("Cookie", &cookie)], None).await;
    assert_eq!(consent.status, 200, "{}", consent.body);
    let csrf = hidden_value(&consent.body, "csrf").expect("csrf no consentimento");
    let mut fields: Vec<(&str, &str)> = vec![
        ("csrf", &csrf),
        ("decision", "approve"),
        ("client_id", client_id),
        ("redirect_uri", redirect_uri),
        ("state", "estado1"),
        ("response_type", "code"),
        ("code_challenge", CHALLENGE),
        ("code_challenge_method", "S256"),
        ("requested_scope", &scope_joined),
    ];
    for scope in scopes {
        fields.push(("scope", scope));
    }
    let result = request(
        addr,
        "POST",
        "/auth/authorize",
        &[("Cookie", &cookie)],
        Some(&form_body(&fields)),
    )
    .await;
    assert_eq!(result.status, 302, "{}", result.body);
    code_from_location(result.header("location").expect("location"))
}

/// POST de verificação ao authorization endpoint, sem sessão — o
/// POST que o webmention.rocks faz no retorno do consentimento.
async fn verify_at_authorize(addr: std::net::SocketAddr, fields: &[(&str, &str)]) -> HttpResult {
    request(
        addr,
        "POST",
        "/auth/authorize",
        &[],
        Some(&form_body(fields)),
    )
    .await
}

fn verify_fields<'a>(
    code: &'a str,
    client_id: &'a str,
    redirect_uri: &'a str,
    verifier: &'a str,
) -> Vec<(&'a str, &'a str)> {
    vec![
        ("grant_type", "authorization_code"),
        ("code", code),
        ("client_id", client_id),
        ("redirect_uri", redirect_uri),
        ("code_verifier", verifier),
    ]
}

// ---- Testes ---------------------------------------------------------------

#[tokio::test]
async fn verificacao_valida_devolve_me_sem_token_nem_sessao() {
    let client = serve_client().await;
    let client_id = format!("http://{client}/");
    let redirect_uri = format!("http://{client}/callback");
    let (_store, addr) = serve_trama(store_with_password(), client).await;

    // Fluxo de identidade: nenhum escopo pedido nem concedido.
    let code = consent_code(addr, &client_id, &redirect_uri, &[]).await;
    let result = verify_at_authorize(
        addr,
        &verify_fields(&code, &client_id, &redirect_uri, VERIFIER),
    )
    .await;
    assert_eq!(result.status, 200, "{}", result.body);
    assert_eq!(result.header("cache-control"), Some("no-store"));
    let body = result.json();
    assert_eq!(body["me"], ME);
    assert!(
        body.get("access_token").is_none(),
        "verificação não emite token: {}",
        result.body
    );
}

#[tokio::test]
async fn verificacao_de_codigo_com_escopo_tambem_nao_emite_token() {
    let client = serve_client().await;
    let client_id = format!("http://{client}/");
    let redirect_uri = format!("http://{client}/callback");
    let (_store, addr) = serve_trama(store_with_password(), client).await;

    let code = consent_code(addr, &client_id, &redirect_uri, &["post:write"]).await;
    let result = verify_at_authorize(
        addr,
        &verify_fields(&code, &client_id, &redirect_uri, VERIFIER),
    )
    .await;
    assert_eq!(result.status, 200, "{}", result.body);
    let body = result.json();
    assert_eq!(body["me"], ME);
    assert!(
        body.get("access_token").is_none(),
        "token é assunto do token endpoint: {}",
        result.body
    );
}

#[tokio::test]
async fn verificacao_reusada_eh_invalid_grant() {
    let client = serve_client().await;
    let client_id = format!("http://{client}/");
    let redirect_uri = format!("http://{client}/callback");
    let (_store, addr) = serve_trama(store_with_password(), client).await;

    let code = consent_code(addr, &client_id, &redirect_uri, &[]).await;
    let fields = verify_fields(&code, &client_id, &redirect_uri, VERIFIER);
    let first = verify_at_authorize(addr, &fields).await;
    assert_eq!(first.status, 200, "{}", first.body);
    let second = verify_at_authorize(addr, &fields).await;
    assert_eq!(second.status, 400, "{}", second.body);
    assert_eq!(second.header("cache-control"), Some("no-store"));
    assert_eq!(second.json()["error"], "invalid_grant");
}

#[tokio::test]
async fn verificacao_codigo_desconhecido_eh_invalid_grant() {
    let client = serve_client().await;
    let client_id = format!("http://{client}/");
    let redirect_uri = format!("http://{client}/callback");
    let (_store, addr) = serve_trama(store_with_password(), client).await;

    let result = verify_at_authorize(
        addr,
        &verify_fields("codigo-que-nao-existe", &client_id, &redirect_uri, VERIFIER),
    )
    .await;
    assert_eq!(result.status, 400, "{}", result.body);
    assert_eq!(result.json()["error"], "invalid_grant");
}

#[tokio::test]
async fn verificacao_verificador_errado_queima_o_codigo() {
    let client = serve_client().await;
    let client_id = format!("http://{client}/");
    let redirect_uri = format!("http://{client}/callback");
    let (_store, addr) = serve_trama(store_with_password(), client).await;

    let code = consent_code(addr, &client_id, &redirect_uri, &[]).await;
    let wrong = verify_at_authorize(
        addr,
        &verify_fields(&code, &client_id, &redirect_uri, "verificador-errado"),
    )
    .await;
    assert_eq!(wrong.status, 400, "{}", wrong.body);
    assert_eq!(wrong.json()["error"], "invalid_grant");
    // Tentativa errada consumiu o código: nem o verificador certo serve.
    let right = verify_at_authorize(
        addr,
        &verify_fields(&code, &client_id, &redirect_uri, VERIFIER),
    )
    .await;
    assert_eq!(right.status, 400, "{}", right.body);
    assert_eq!(right.json()["error"], "invalid_grant");
}

#[tokio::test]
async fn verificacao_codigo_expirado_eh_invalid_grant() {
    let client = serve_client().await;
    let client_id = format!("http://{client}/");
    let redirect_uri = format!("http://{client}/callback");
    let (store, addr) = serve_trama(store_with_password(), client).await;

    // Código emitido no passado distante: nasce expirado para o
    // relógio do servidor.
    let code = trama_identity::issue_auth_code(
        &store,
        &client_id,
        &redirect_uri,
        Vec::new(),
        CHALLENGE,
        "2020-01-01T00:00:00Z",
    )
    .unwrap();
    let result = verify_at_authorize(
        addr,
        &verify_fields(&code, &client_id, &redirect_uri, VERIFIER),
    )
    .await;
    assert_eq!(result.status, 400, "{}", result.body);
    assert_eq!(result.json()["error"], "invalid_grant");
}

#[tokio::test]
async fn verificacao_sem_verificador_eh_invalid_request_e_nao_consome() {
    let client = serve_client().await;
    let client_id = format!("http://{client}/");
    let redirect_uri = format!("http://{client}/callback");
    let (_store, addr) = serve_trama(store_with_password(), client).await;

    let code = consent_code(addr, &client_id, &redirect_uri, &[]).await;
    let incomplete = verify_at_authorize(
        addr,
        &[
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("client_id", &client_id),
            ("redirect_uri", &redirect_uri),
        ],
    )
    .await;
    assert_eq!(incomplete.status, 400, "{}", incomplete.body);
    assert_eq!(incomplete.json()["error"], "invalid_request");
    // Pedido malformado não é tentativa de resgate: o código segue vivo.
    let complete = verify_at_authorize(
        addr,
        &verify_fields(&code, &client_id, &redirect_uri, VERIFIER),
    )
    .await;
    assert_eq!(complete.status, 200, "{}", complete.body);
    assert_eq!(complete.json()["me"], ME);
}

#[tokio::test]
async fn verificacao_grant_diferente_eh_unsupported_grant_type() {
    let client = serve_client().await;
    let client_id = format!("http://{client}/");
    let redirect_uri = format!("http://{client}/callback");
    let (_store, addr) = serve_trama(store_with_password(), client).await;

    let code = consent_code(addr, &client_id, &redirect_uri, &[]).await;
    let result = verify_at_authorize(
        addr,
        &[
            ("grant_type", "password"),
            ("code", &code),
            ("client_id", &client_id),
            ("redirect_uri", &redirect_uri),
            ("code_verifier", VERIFIER),
        ],
    )
    .await;
    assert_eq!(result.status, 400, "{}", result.body);
    assert_eq!(result.json()["error"], "unsupported_grant_type");
}
