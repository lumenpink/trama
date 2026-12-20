//! Endpoint de autorização IndieAuth (#29, SPEC-013): login com
//! volta, consentimento, PKCE obrigatório, validação de redirect_uri
//! contra o declarado pelo cliente, código de uso único e resgate
//! com PKCE — tudo por HTTP de verdade, com a página do cliente num
//! fixture local e o fetch guardado apontado só para ele.

use axum::extract::State as AxumState;
use axum::http::HeaderMap;
use axum::response::Html;
use axum::Router;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use trama_identity::SessionSigner;
use trama_server::{router, router_with_admin, GuardedFetcher};
use trama_storage_sqlite::{ActorProfile, SqliteStore};

const NOW: &str = "2026-12-14T12:00:00Z";
const PASSWORD: &str = "senha-forte-123";
const BASE: &str = "https://lumen.pink";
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

#[derive(Clone)]
struct ClientPage {
    html: String,
    link: Option<String>,
}

async fn client_home(AxumState(page): AxumState<ClientPage>) -> (HeaderMap, Html<String>) {
    let mut headers = HeaderMap::new();
    if let Some(link) = &page.link {
        headers.insert("link", link.parse().expect("link header válido"));
    }
    (headers, Html(page.html))
}

async fn serve_client(html: &str, link: Option<String>) -> std::net::SocketAddr {
    let app = Router::new()
        .route("/", axum::routing::get(client_home))
        .with_state(ClientPage {
            html: html.to_string(),
            link,
        });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    addr
}

/// Sobe o Trama com cliente web e o fetcher guardado liberado só para
/// o fixture do cliente. Devolve (store, endereço).
async fn serve_trama(
    store: SqliteStore,
    client_addr: std::net::SocketAddr,
) -> (SqliteStore, std::net::SocketAddr) {
    let router = router_with_admin(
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

// ---- Cliente HTTP cru (mesmo padrão dos testes do #11) --------------------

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
    cookie: Option<&str>,
    body: Option<&str>,
) -> HttpResult {
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let mut raw_request =
        format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n");
    if let Some(cookie) = cookie {
        raw_request.push_str(&format!("Cookie: {cookie}\r\n"));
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

/// Login direto (sem `next`): devolve o cookie de sessão.
async fn login(addr: std::net::SocketAddr) -> String {
    let page = request(addr, "GET", "/admin/login", None, None).await;
    assert_eq!(page.status, 200, "{}", page.body);
    let csrf = hidden_value(&page.body, "csrf").expect("csrf no login");
    let csrf_cookie = page.cookie("trama_csrf").expect("cookie csrf");
    let result = request(
        addr,
        "POST",
        "/admin/login",
        Some(&format!("trama_csrf={csrf_cookie}")),
        Some(&form_body(&[("password", PASSWORD), ("csrf", &csrf)])),
    )
    .await;
    assert_eq!(result.status, 303, "{}", result.body);
    let session = result.cookie("trama_session").expect("cookie de sessão");
    format!("trama_session={session}")
}

/// Caminho do authorize na ordem canônica dos parâmetros.
fn authorize_path(params: &[(&str, &str)]) -> String {
    format!("/auth/authorize?{}", form_body(params))
}

fn base_params<'a>(client_id: &'a str, redirect_uri: &'a str) -> Vec<(&'a str, &'a str)> {
    vec![
        ("response_type", "code"),
        ("client_id", client_id),
        ("redirect_uri", redirect_uri),
        ("state", "estado1"),
        ("code_challenge", CHALLENGE),
        ("code_challenge_method", "S256"),
    ]
}

/// POST da decisão a partir de uma página de consentimento já aberta.
async fn decide(
    addr: std::net::SocketAddr,
    cookie: &str,
    consent_html: &str,
    fields: &[(&str, &str)],
) -> HttpResult {
    let csrf = hidden_value(consent_html, "csrf").expect("csrf no consentimento");
    let mut all: Vec<(&str, &str)> = vec![("csrf", &csrf)];
    all.extend_from_slice(fields);
    request(
        addr,
        "POST",
        "/auth/authorize",
        Some(cookie),
        Some(&form_body(&all)),
    )
    .await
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

// ---- Testes ---------------------------------------------------------------

#[tokio::test]
async fn sem_sessao_vai_pro_login_e_volta_pro_consentimento() {
    let client = serve_client("<html><body><h1>Cliente</h1></body></html>", None).await;
    let client_id = format!("http://{client}/");
    let redirect_uri = format!("http://{client}/callback");
    let (_store, addr) = serve_trama(store_with_password(), client).await;

    let path = authorize_path(&base_params(&client_id, &redirect_uri));
    // Sem sessão: 303 para o login, com `next` para o pedido intacto.
    let result = request(addr, "GET", &path, None, None).await;
    assert_eq!(result.status, 303, "{}", result.body);
    let login_url = result.header("location").expect("location").to_string();
    assert!(login_url.starts_with("/admin/login?next="), "{login_url}");

    // Login pela URL indicada: o form carrega o `next`, e o sucesso
    // devolve a operadora exatamente ao pedido de autorização.
    let page = request(addr, "GET", &login_url, None, None).await;
    assert_eq!(page.status, 200, "{}", page.body);
    let csrf = hidden_value(&page.body, "csrf").expect("csrf no login");
    let next = hidden_value(&page.body, "next").expect("next no login");
    assert_eq!(next, path);
    let csrf_cookie = page.cookie("trama_csrf").expect("cookie csrf");
    let result = request(
        addr,
        "POST",
        "/admin/login",
        Some(&format!("trama_csrf={csrf_cookie}")),
        Some(&form_body(&[
            ("password", PASSWORD),
            ("csrf", &csrf),
            ("next", &next),
        ])),
    )
    .await;
    assert_eq!(result.status, 303, "{}", result.body);
    assert_eq!(result.header("location"), Some(path.as_str()));
    let session = result.cookie("trama_session").expect("cookie de sessão");

    // De volta ao authorize, agora com sessão: a tela de consentimento.
    let consent = request(
        addr,
        "GET",
        &path,
        Some(&format!("trama_session={session}")),
        None,
    )
    .await;
    assert_eq!(consent.status, 200, "{}", consent.body);
    assert!(consent.body.contains(&client_id), "{}", consent.body);
    assert!(consent.body.contains(&redirect_uri), "{}", consent.body);
}

#[tokio::test]
async fn login_com_next_externo_cai_no_painel() {
    let client = serve_client("<html></html>", None).await;
    let (_store, addr) = serve_trama(store_with_password(), client).await;

    let page = request(
        addr,
        "GET",
        "/admin/login?next=https%3A%2F%2Ffora.exemplo%2Froubo",
        None,
        None,
    )
    .await;
    assert_eq!(page.status, 200, "{}", page.body);
    // `next` que não é o authorize nem entra no formulário.
    assert!(hidden_value(&page.body, "next").is_none(), "{}", page.body);
    let csrf = hidden_value(&page.body, "csrf").unwrap();
    let csrf_cookie = page.cookie("trama_csrf").unwrap();
    let result = request(
        addr,
        "POST",
        "/admin/login",
        Some(&format!("trama_csrf={csrf_cookie}")),
        Some(&form_body(&[
            ("password", PASSWORD),
            ("csrf", &csrf),
            ("next", "https://fora.exemplo/roubo"),
        ])),
    )
    .await;
    assert_eq!(result.status, 303);
    assert_eq!(result.header("location"), Some("/admin"));
}

#[tokio::test]
async fn fluxo_completo_consentir_gera_codigo_de_uso_unico() {
    // Redirect de OUTRA autoridade (porta diferente), declarado na
    // página do cliente com <link rel="redirect_uri">.
    let declared = "http://127.0.0.1:65535/callback";
    let html = format!(
        "<html><head><link rel=\"redirect_uri\" href=\"{declared}\"></head>\
         <body><div class=\"h-app\"><span class=\"p-name\">Cliente de Teste</span></div></body></html>"
    );
    let client = serve_client(&html, None).await;
    let client_id = format!("http://{client}/");
    let (store, addr) = serve_trama(store_with_password(), client).await;
    let cookie = login(addr).await;

    let mut params = base_params(&client_id, declared);
    params.insert(4, ("scope", "post:write media:upload"));
    let path = authorize_path(&params);
    let consent = request(addr, "GET", &path, Some(&cookie), None).await;
    assert_eq!(consent.status, 200, "{}", consent.body);
    // O nome descoberto do cliente aparece na tela.
    assert!(
        consent.body.contains("Cliente de Teste"),
        "{}",
        consent.body
    );

    let result = decide(
        addr,
        &cookie,
        &consent.body,
        &[
            ("decision", "approve"),
            ("client_id", &client_id),
            ("redirect_uri", declared),
            ("state", "estado1"),
            ("response_type", "code"),
            ("code_challenge", CHALLENGE),
            ("code_challenge_method", "S256"),
            ("requested_scope", "post:write media:upload"),
            ("scope", "post:write"),
            ("scope", "media:upload"),
        ],
    )
    .await;
    assert_eq!(result.status, 302, "{}", result.body);
    let location = result.header("location").expect("location").to_string();
    assert!(
        location.starts_with(&format!("{declared}?code=")),
        "{location}"
    );
    assert!(location.contains("&state=estado1"), "{location}");
    assert!(
        location.contains("&iss=https%3A%2F%2Flumen.pink"),
        "{location}"
    );
    let code = code_from_location(&location);

    // Resgate com o verificador certo: a concessão sai uma vez só.
    let now = trama_storage_sqlite::now_rfc3339();
    let grant =
        trama_identity::redeem_auth_code(&store, &code, &client_id, declared, VERIFIER, &now)
            .unwrap()
            .expect("resgate válido");
    assert_eq!(grant.client_id, client_id);
    assert_eq!(grant.redirect_uri, declared);
    assert_eq!(grant.scopes, vec!["post:write", "media:upload"]);
    let again =
        trama_identity::redeem_auth_code(&store, &code, &client_id, declared, VERIFIER, &now)
            .unwrap();
    assert!(again.is_none(), "código reutilizado não pode resgatar");
}

#[tokio::test]
async fn resgate_com_pkce_errado_queima_e_codigo_expirado_falha() {
    let store = store_with_password();
    let client_id = "https://cliente.exemplo/";
    let redirect_uri = "https://cliente.exemplo/callback";
    let now = trama_storage_sqlite::now_rfc3339();

    let code = trama_identity::issue_auth_code(
        &store,
        client_id,
        redirect_uri,
        vec!["post:write".to_string()],
        CHALLENGE,
        &now,
    )
    .unwrap();
    // Verificador errado: falha — e queima o código.
    let wrong = trama_identity::redeem_auth_code(
        &store,
        &code,
        client_id,
        redirect_uri,
        "verificador-errado-verificador-errado-errado",
        &now,
    )
    .unwrap();
    assert!(wrong.is_none());
    let right_after =
        trama_identity::redeem_auth_code(&store, &code, client_id, redirect_uri, VERIFIER, &now)
            .unwrap();
    assert!(right_after.is_none(), "tentativa errada queima o código");

    // Vínculo errado (outro redirect) também falha.
    let code2 =
        trama_identity::issue_auth_code(&store, client_id, redirect_uri, vec![], CHALLENGE, &now)
            .unwrap();
    let unbound = trama_identity::redeem_auth_code(
        &store,
        &code2,
        client_id,
        "https://cliente.exemplo/outro",
        VERIFIER,
        &now,
    )
    .unwrap();
    assert!(unbound.is_none());

    // Código emitido há muito tempo: expirado (TTL de 10 minutos).
    let old = trama_identity::issue_auth_code(
        &store,
        client_id,
        redirect_uri,
        vec![],
        CHALLENGE,
        "2020-01-01T00:00:00Z",
    )
    .unwrap();
    let expired =
        trama_identity::redeem_auth_code(&store, &old, client_id, redirect_uri, VERIFIER, &now)
            .unwrap();
    assert!(expired.is_none());
}

#[tokio::test]
async fn sem_pkce_ou_metodo_plain_recusa_sem_redirect() {
    let client = serve_client("<html></html>", None).await;
    let client_id = format!("http://{client}/");
    let redirect_uri = format!("http://{client}/callback");
    let (_store, addr) = serve_trama(store_with_password(), client).await;
    let cookie = login(addr).await;

    // Sem code_challenge.
    let mut params = base_params(&client_id, &redirect_uri);
    params.retain(|(key, _)| *key != "code_challenge" && *key != "code_challenge_method");
    let result = request(addr, "GET", &authorize_path(&params), Some(&cookie), None).await;
    assert_eq!(result.status, 400, "{}", result.body);
    assert!(result.header("location").is_none());

    // Método plain (ou ausente, que no RFC 7636 é plain): recusa igual.
    let mut params = base_params(&client_id, &redirect_uri);
    params.retain(|(key, _)| *key != "code_challenge_method");
    params.push(("code_challenge_method", "plain"));
    let result = request(addr, "GET", &authorize_path(&params), Some(&cookie), None).await;
    assert_eq!(result.status, 400, "{}", result.body);
    assert!(result.header("location").is_none());
}

#[tokio::test]
async fn redirect_nao_declarado_de_outra_autoridade_recusa() {
    // A página do cliente não declara redirect nenhum; o pedido mira
    // outra autoridade (porta 65535): recusa, sem redirect.
    let client = serve_client("<html><body>sem declaração</body></html>", None).await;
    let client_id = format!("http://{client}/");
    let (_store, addr) = serve_trama(store_with_password(), client).await;
    let cookie = login(addr).await;

    let path = authorize_path(&base_params(&client_id, "http://127.0.0.1:65535/callback"));
    let result = request(addr, "GET", &path, Some(&cookie), None).await;
    assert_eq!(result.status, 400, "{}", result.body);
    assert!(result.header("location").is_none());
}

#[tokio::test]
async fn escopo_concedido_eh_o_consentido_nem_mais_nem_o_pedido() {
    let client = serve_client("<html></html>", None).await;
    let client_id = format!("http://{client}/");
    let redirect_uri = format!("http://{client}/callback");
    let (store, addr) = serve_trama(store_with_password(), client).await;
    let cookie = login(addr).await;

    // O cliente pede um escopo fora do vocabulário ("create", do
    // Micropub): ele não vira opção concedível na tela.
    let mut params = base_params(&client_id, &redirect_uri);
    params.insert(4, ("scope", "post:write media:upload create"));
    let consent = request(addr, "GET", &authorize_path(&params), Some(&cookie), None).await;
    assert_eq!(consent.status, 200, "{}", consent.body);
    assert!(
        consent.body.contains("value=\"post:write\""),
        "{}",
        consent.body
    );
    assert!(
        consent.body.contains("value=\"media:upload\""),
        "{}",
        consent.body
    );
    assert!(
        !consent.body.contains("value=\"create\""),
        "{}",
        consent.body
    );

    // A operadora marca só post:write; o POST ainda tenta embutir
    // "create" (form adulterado): a concessão é o consentido.
    let result = decide(
        addr,
        &cookie,
        &consent.body,
        &[
            ("decision", "approve"),
            ("client_id", &client_id),
            ("redirect_uri", &redirect_uri),
            ("state", "estado1"),
            ("response_type", "code"),
            ("code_challenge", CHALLENGE),
            ("code_challenge_method", "S256"),
            ("requested_scope", "post:write media:upload create"),
            ("scope", "post:write"),
            ("scope", "create"),
        ],
    )
    .await;
    assert_eq!(result.status, 302, "{}", result.body);
    let code = code_from_location(result.header("location").expect("location"));
    let now = trama_storage_sqlite::now_rfc3339();
    let grant =
        trama_identity::redeem_auth_code(&store, &code, &client_id, &redirect_uri, VERIFIER, &now)
            .unwrap()
            .expect("resgate válido");
    assert_eq!(grant.scopes, vec!["post:write"]);
}

#[tokio::test]
async fn negar_redireciona_com_access_denied_e_state() {
    let client = serve_client("<html></html>", None).await;
    let client_id = format!("http://{client}/");
    let redirect_uri = format!("http://{client}/callback");
    let (_store, addr) = serve_trama(store_with_password(), client).await;
    let cookie = login(addr).await;

    let path = authorize_path(&base_params(&client_id, &redirect_uri));
    let consent = request(addr, "GET", &path, Some(&cookie), None).await;
    assert_eq!(consent.status, 200, "{}", consent.body);
    let result = decide(
        addr,
        &cookie,
        &consent.body,
        &[
            ("decision", "deny"),
            ("client_id", &client_id),
            ("redirect_uri", &redirect_uri),
            ("state", "estado1"),
            ("response_type", "code"),
            ("code_challenge", CHALLENGE),
            ("code_challenge_method", "S256"),
            ("requested_scope", ""),
        ],
    )
    .await;
    assert_eq!(result.status, 302, "{}", result.body);
    assert_eq!(
        result.header("location"),
        Some(format!("{redirect_uri}?error=access_denied&state=estado1").as_str())
    );
}

#[tokio::test]
async fn fluxo_de_identidade_sem_escopo_e_response_type_id() {
    let client = serve_client("<html></html>", None).await;
    let client_id = format!("http://{client}/");
    let redirect_uri = format!("http://{client}/callback");
    let (store, addr) = serve_trama(store_with_password(), client).await;
    let cookie = login(addr).await;

    // Sem scope: a tela é de confirmação de identidade, sem checkbox.
    let path = authorize_path(&base_params(&client_id, &redirect_uri));
    let consent = request(addr, "GET", &path, Some(&cookie), None).await;
    assert_eq!(consent.status, 200, "{}", consent.body);
    assert!(consent.body.contains("identidade"), "{}", consent.body);
    assert!(!consent.body.contains("name=\"scope\""), "{}", consent.body);

    let result = decide(
        addr,
        &cookie,
        &consent.body,
        &[
            ("decision", "approve"),
            ("client_id", &client_id),
            ("redirect_uri", &redirect_uri),
            ("state", "estado1"),
            ("response_type", "code"),
            ("code_challenge", CHALLENGE),
            ("code_challenge_method", "S256"),
            ("requested_scope", ""),
        ],
    )
    .await;
    assert_eq!(result.status, 302, "{}", result.body);
    let code = code_from_location(result.header("location").expect("location"));
    let now = trama_storage_sqlite::now_rfc3339();
    let grant =
        trama_identity::redeem_auth_code(&store, &code, &client_id, &redirect_uri, VERIFIER, &now)
            .unwrap()
            .expect("resgate válido");
    assert!(grant.scopes.is_empty(), "identidade não concede escopo");

    // O apelido legado response_type=id abre a mesma tela.
    let mut params = base_params(&client_id, &redirect_uri);
    params.retain(|(key, _)| *key != "response_type");
    params.insert(0, ("response_type", "id"));
    let consent = request(addr, "GET", &authorize_path(&params), Some(&cookie), None).await;
    assert_eq!(consent.status, 200, "{}", consent.body);
    assert!(consent.body.contains("identidade"), "{}", consent.body);
}

#[tokio::test]
async fn consentimento_sem_csrf_valido_e_403() {
    let client = serve_client("<html></html>", None).await;
    let client_id = format!("http://{client}/");
    let redirect_uri = format!("http://{client}/callback");
    let (_store, addr) = serve_trama(store_with_password(), client).await;
    let cookie = login(addr).await;

    let result = request(
        addr,
        "POST",
        "/auth/authorize",
        Some(&cookie),
        Some(&form_body(&[
            ("csrf", "forjado"),
            ("decision", "approve"),
            ("client_id", &client_id),
            ("redirect_uri", &redirect_uri),
            ("code_challenge", CHALLENGE),
            ("code_challenge_method", "S256"),
        ])),
    )
    .await;
    assert_eq!(result.status, 403, "{}", result.body);
}

/// Valor de um atributo `nome="valor"` dentro de uma tag solta.
fn atributo(tag: &str, nome: &str) -> Option<String> {
    let marker = format!("{nome}=\"");
    let start = tag.find(&marker)? + marker.len();
    let end = tag[start..].find('"')? + start;
    Some(tag[start..end].replace("&amp;", "&"))
}

/// Campos que um navegador enviaria ao submeter o formulário de
/// consentimento **como renderizado** (#74, SPEC-027): só o que está
/// entre `<form>` e `</form>` — campos ocultos, caixas marcadas e o
/// botão da decisão (`approve`). Controle fora do formulário não
/// entra, exatamente como no navegador.
fn campos_do_formulario_renderizado(html: &str) -> Vec<(String, String)> {
    let inicio = html.find("<form").expect("formulário na página");
    let fim = html[inicio..].find("</form>").expect("fim do formulário") + inicio;
    let form = &html[inicio..fim];
    let mut campos = Vec::new();
    let mut resto = form;
    while let Some(pos) = resto.find("<input") {
        let tag_fim = resto[pos..].find('>').expect("fim da tag input") + pos;
        let tag = &resto[pos..tag_fim];
        match atributo(tag, "type").as_deref() {
            Some("hidden") => {
                if let (Some(nome), Some(valor)) = (atributo(tag, "name"), atributo(tag, "value")) {
                    campos.push((nome, valor));
                }
            }
            Some("checkbox") if tag.contains("checked") => {
                if let (Some(nome), Some(valor)) = (atributo(tag, "name"), atributo(tag, "value")) {
                    campos.push((nome, valor));
                }
            }
            _ => {}
        }
        resto = &resto[tag_fim + 1..];
    }
    // O botão clicado também é campo do formulário no navegador.
    let botao = format!("name=\"decision\" value=\"approve\"");
    assert!(form.contains(&botao), "botão de aprovação no formulário");
    campos.push(("decision".to_string(), "approve".to_string()));
    campos
}

#[tokio::test]
async fn consentimento_como_renderizado_carrega_os_escopos_no_resgate() {
    let client = serve_client("<html></html>", None).await;
    let client_id = format!("http://{client}/");
    let redirect_uri = format!("http://{client}/callback");
    let (store, addr) = serve_trama(store_with_password(), client).await;
    let cookie = login(addr).await;

    let mut params = base_params(&client_id, &redirect_uri);
    params.insert(4, ("scope", "post:write media:upload"));
    let consent = request(addr, "GET", &authorize_path(&params), Some(&cookie), None).await;
    assert_eq!(consent.status, 200, "{}", consent.body);

    // Submete só o que um navegador enviaria a partir do HTML
    // renderizado — nada de montar o corpo à mão com os escopos.
    let campos = campos_do_formulario_renderizado(&consent.body);
    let fields: Vec<(&str, &str)> = campos
        .iter()
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect();
    let result = request(
        addr,
        "POST",
        "/auth/authorize",
        Some(&cookie),
        Some(&form_body(&fields)),
    )
    .await;
    assert_eq!(result.status, 302, "{}", result.body);
    let code = code_from_location(result.header("location").expect("location"));
    let now = trama_storage_sqlite::now_rfc3339();
    let grant =
        trama_identity::redeem_auth_code(&store, &code, &client_id, &redirect_uri, VERIFIER, &now)
            .unwrap()
            .expect("resgate válido");
    assert_eq!(grant.scopes, vec!["post:write", "media:upload"]);
}

#[tokio::test]
async fn sem_cliente_web_authorize_e_503() {
    let store = store_with_password();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, router(store)).await.unwrap();
    });
    let path = authorize_path(&base_params(
        "https://cliente.exemplo/",
        "https://cliente.exemplo/callback",
    ));
    let result = request(addr, "GET", &path, None, None).await;
    assert_eq!(result.status, 503, "{}", result.body);
}
