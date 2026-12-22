//! Micropub — criação de note/article (#40, SPEC-016): a primeira
//! rota de API com operação, sobre a régua `api_auth` (SPEC-015) e
//! sobre o MESMO miolo de criação do compositor do painel
//! (`compose::create_entry`). Token IndieAuth `post:write` cria por
//! form-encoded e por JSON, e o post aparece na página canônica, na
//! home e no feed como o do painel; sem token é 401, sem o escopo
//! é 403, validação do core é 400 e não cria nada.

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use trama_server::{router_with_fetcher, GuardedFetcher};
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

fn indieauth_token(store: &SqliteStore, scopes: &[&str]) -> String {
    trama_identity::create_indieauth_token(
        store,
        CLIENT,
        scopes.iter().map(|scope| scope.to_string()).collect(),
        NOW,
    )
    .unwrap()
    .token
}

async fn serve(store: SqliteStore) -> std::net::SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = router_with_fetcher(store, GuardedFetcher::new(), false);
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
    content_type: Option<&str>,
    body: &str,
) -> HttpResult {
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let mut raw_request =
        format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n");
    if let Some(value) = authorization {
        raw_request.push_str(&format!("Authorization: {value}\r\n"));
    }
    if let Some(value) = content_type {
        raw_request.push_str(&format!("Content-Type: {value}\r\n"));
    }
    if method == "POST" {
        raw_request.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    raw_request.push_str("\r\n");
    raw_request.push_str(body);
    stream.write_all(raw_request.as_bytes()).await.unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).await.unwrap();
    let (head, resp_body) = raw.split_once("\r\n\r\n").unwrap_or((&raw, ""));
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
        body: resp_body.to_string(),
    }
}

fn bearer(token: &str) -> String {
    format!("Bearer {token}")
}

fn urlencode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn form_body(fields: &[(&str, &str)]) -> String {
    fields
        .iter()
        .map(|(k, v)| format!("{}={}", urlencode(k), urlencode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

async fn post_form(
    addr: std::net::SocketAddr,
    authorization: Option<&str>,
    fields: &[(&str, &str)],
) -> HttpResult {
    request(
        addr,
        "POST",
        "/micropub",
        authorization,
        Some("application/x-www-form-urlencoded"),
        &form_body(fields),
    )
    .await
}

async fn post_json(
    addr: std::net::SocketAddr,
    authorization: Option<&str>,
    json: &serde_json::Value,
) -> HttpResult {
    request(
        addr,
        "POST",
        "/micropub",
        authorization,
        Some("application/json"),
        &json.to_string(),
    )
    .await
}

async fn get(addr: std::net::SocketAddr, path: &str) -> HttpResult {
    request(addr, "GET", path, None, None, "").await
}

/// O caminho (path) de uma URL canônica devolvida no `Location`.
fn path_of(url: &str) -> &str {
    url.strip_prefix(BASE).unwrap_or(url)
}

// ---- Descoberta -----------------------------------------------------------

#[tokio::test]
async fn home_anuncia_micropub_no_header_e_no_html() {
    let addr = serve(store()).await;

    let home = get(addr, "/").await;
    assert_eq!(home.status, 200, "{}", home.body);
    let link = home.header("link").unwrap_or_default();
    assert!(
        link.contains(&format!("<{BASE}/micropub>; rel=\"micropub\"")),
        "Link header sem micropub: {link}"
    );
    assert!(
        home.body
            .contains(&format!("<link rel=\"micropub\" href=\"{BASE}/micropub\">")),
        "HTML sem a tag micropub"
    );
}

// ---- Criação --------------------------------------------------------------

#[tokio::test]
async fn cria_note_por_form_e_aparece_como_a_do_painel() {
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let addr = serve(store.clone()).await;

    let created = post_form(
        addr,
        Some(&bearer(&token)),
        &[
            ("h", "entry"),
            ("content", "Primeira nota via Micropub"),
            ("category[]", "teste"),
            ("category[]", "indieweb"),
        ],
    )
    .await;
    assert_eq!(created.status, 201, "{}", created.body);
    let location = created.header("location").expect("201 sem Location");
    assert_eq!(location, format!("{BASE}/notes/primeira-nota-via-micropub"));

    // Página canônica, home e feed enxergam a nota como a do painel.
    let page = get(addr, path_of(location)).await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(
        page.body.contains("Primeira nota via Micropub"),
        "{}",
        page.body
    );
    assert!(page.body.contains("h-entry"), "{}", page.body);

    let home = get(addr, "/").await;
    assert!(
        home.body.contains("Primeira nota via Micropub"),
        "{}",
        home.body
    );

    let feed = get(addr, "/feed.json").await;
    assert!(
        feed.body.contains("Primeira nota via Micropub"),
        "{}",
        feed.body
    );

    // E o miolo é o mesmo: tags e tipo nasceram no banco.
    let entries = store.recent_entries(10).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].entry_type, trama_core::EntryType::Note);
    assert_eq!(entries[0].tags, vec!["teste", "indieweb"]);
}

#[tokio::test]
async fn cria_article_por_form() {
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let addr = serve(store).await;

    let created = post_form(
        addr,
        Some(&bearer(&token)),
        &[
            ("h", "entry"),
            ("name", "Um artigo de teste"),
            ("content", "Corpo do artigo em Markdown."),
        ],
    )
    .await;
    assert_eq!(created.status, 201, "{}", created.body);
    let location = created.header("location").expect("201 sem Location");
    assert_eq!(location, format!("{BASE}/articles/um-artigo-de-teste"));

    let page = get(addr, path_of(location)).await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(page.body.contains("Um artigo de teste"), "{}", page.body);
    assert!(page.body.contains("Corpo do artigo"), "{}", page.body);
}

#[tokio::test]
async fn cria_note_por_json() {
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let addr = serve(store.clone()).await;

    let created = post_json(
        addr,
        Some(&bearer(&token)),
        &serde_json::json!({
            "type": ["h-entry"],
            "properties": {
                "content": ["Nota JSON via Micropub"],
                "category": ["json"],
            },
        }),
    )
    .await;
    assert_eq!(created.status, 201, "{}", created.body);
    let location = created.header("location").expect("201 sem Location");
    assert_eq!(location, format!("{BASE}/notes/nota-json-via-micropub"));

    let page = get(addr, path_of(location)).await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(
        page.body.contains("Nota JSON via Micropub"),
        "{}",
        page.body
    );

    let entries = store.recent_entries(10).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].tags, vec!["json"]);
}

#[tokio::test]
async fn cria_article_por_json_com_content_objeto() {
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let addr = serve(store).await;

    let created = post_json(
        addr,
        Some(&bearer(&token)),
        &serde_json::json!({
            "type": ["h-entry"],
            "properties": {
                "name": ["Artigo JSON"],
                "content": [{"value": "Texto do artigo.", "html": "<p>Texto do artigo.</p>"}],
            },
        }),
    )
    .await;
    assert_eq!(created.status, 201, "{}", created.body);
    let location = created.header("location").expect("201 sem Location");
    assert_eq!(location, format!("{BASE}/articles/artigo-json"));

    let page = get(addr, path_of(location)).await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(page.body.contains("Artigo JSON"), "{}", page.body);
    assert!(page.body.contains("Texto do artigo."), "{}", page.body);
}

// ---- A régua: 401 e 403 -----------------------------------------------------

#[tokio::test]
async fn sem_token_recebe_401() {
    let addr = serve(store()).await;

    let result = post_form(addr, None, &[("h", "entry"), ("content", "sem token")]).await;
    assert_eq!(result.status, 401, "{}", result.body);
    assert_eq!(result.json()["error"], "invalid_token");
}

#[tokio::test]
async fn token_de_outro_escopo_recebe_403() {
    let store = store();
    let token = indieauth_token(&store, &["media:upload"]);
    let addr = serve(store).await;

    let result = post_form(
        addr,
        Some(&bearer(&token)),
        &[("h", "entry"), ("content", "escopo errado")],
    )
    .await;
    assert_eq!(result.status, 403, "{}", result.body);
    let json = result.json();
    assert_eq!(json["error"], "insufficient_scope");
    assert_eq!(json["scope"], "post:write");
}

// ---- Validação --------------------------------------------------------------

#[tokio::test]
async fn erro_de_validacao_nao_cria_nada() {
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let addr = serve(store.clone()).await;

    // Nota sem corpo: o validador do core recusa.
    let result = post_form(addr, Some(&bearer(&token)), &[("h", "entry")]).await;
    assert_eq!(result.status, 400, "{}", result.body);
    let json = result.json();
    assert_eq!(json["error"], "invalid_request");
    assert!(
        json["error_description"].is_string(),
        "sem descrição: {}",
        result.body
    );

    // Artigo (com name) também sem corpo: idem.
    let result = post_json(
        addr,
        Some(&bearer(&token)),
        &serde_json::json!({
            "type": ["h-entry"],
            "properties": { "name": ["Só título"] },
        }),
    )
    .await;
    assert_eq!(result.status, 400, "{}", result.body);
    assert_eq!(result.json()["error"], "invalid_request");

    assert!(
        store.recent_entries(10).unwrap().is_empty(),
        "validação falhou mas algo foi criado"
    );
}

// ---- Consultas ---------------------------------------------------------------

#[tokio::test]
async fn q_config_responde_sem_media_endpoint() {
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let addr = serve(store).await;

    let result = request(
        addr,
        "GET",
        "/micropub?q=config",
        Some(&bearer(&token)),
        None,
        "",
    )
    .await;
    assert_eq!(result.status, 200, "{}", result.body);
    let json = result.json();
    assert!(
        json.get("media-endpoint").is_none(),
        "media-endpoint anunciado antes do #41 existir: {}",
        result.body
    );
    assert!(json.get("post-types").is_some(), "{}", result.body);
}

#[tokio::test]
async fn q_sem_suporte_e_erro_nomeado() {
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let addr = serve(store).await;

    let result = request(
        addr,
        "GET",
        "/micropub?q=consulta-inventada",
        Some(&bearer(&token)),
        None,
        "",
    )
    .await;
    assert_eq!(result.status, 400, "{}", result.body);
    assert_eq!(result.json()["error"], "invalid_request");
}
