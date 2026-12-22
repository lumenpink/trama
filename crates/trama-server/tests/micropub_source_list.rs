//! Micropub — `q=source` sem URL lista as publicações (#87,
//! SPEC-031): o cliente descobre os posts do tenant pra poder
//! editar. Hoje o ramo exige `url` e devolve erro. A lista vem
//! em `{"items": [...]}`, mais recentes primeiro, no mesmo
//! formato mf2 do `q=source` unitário mais a propriedade `url`
//! de cada item; `limit`/`offset` paginam; apagadas ficam fora.

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use trama_server::{router_with_fetcher, GuardedFetcher};
use trama_storage_sqlite::{ActorProfile, SqliteStore};

const NOW: &str = "2026-12-22T12:00:00Z";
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

// ---- Cliente HTTP cru (mesmo padrão dos testes de micropub) ----------------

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

async fn get_source(
    addr: std::net::SocketAddr,
    token: &str,
    query: &str,
) -> HttpResult {
    let path = format!("/micropub?q=source{query}");
    request(addr, "GET", &path, Some(&bearer(token)), None, "").await
}

/// Cria uma nota como cliente real e devolve a URL canônica.
async fn cria_nota(
    addr: std::net::SocketAddr,
    token: &str,
    content: &str,
    published: &str,
) -> String {
    let created = post_form(
        addr,
        Some(&bearer(token)),
        &[
            ("h", "entry"),
            ("content", content),
            ("published", published),
        ],
    )
    .await;
    assert_eq!(created.status, 201, "{}", created.body);
    created.header("Location").unwrap().to_string()
}

fn items(resp: &HttpResult) -> Vec<serde_json::Value> {
    assert_eq!(resp.status, 200, "{}", resp.body);
    resp.json()["items"]
        .as_array()
        .expect("a lista vem em items")
        .clone()
}

fn urls_dos(items: &[serde_json::Value]) -> Vec<String> {
    items
        .iter()
        .map(|item| {
            item["properties"]["url"][0]
                .as_str()
                .expect("item sem properties.url")
                .to_string()
        })
        .collect()
}

#[tokio::test]
async fn source_sem_url_lista_os_posts_mais_recentes_primeiro() {
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let addr = serve(store).await;

    let antiga = cria_nota(addr, &token, "Primeira nota.", "2026-12-20T10:00:00Z").await;
    let recente = cria_nota(addr, &token, "Segunda nota.", "2026-12-21T10:00:00Z").await;

    let lista = get_source(addr, &token, "").await;
    let items = items(&lista);
    assert_eq!(items.len(), 2, "{}", lista.body);
    // Mais recente primeiro, e cada item endereçável pela URL.
    assert_eq!(urls_dos(&items), vec![recente.clone(), antiga.clone()]);
    for item in &items {
        assert_eq!(item["type"], serde_json::json!(["h-entry"]));
        assert!(item["properties"]["content"].is_array(), "{item}");
        assert!(item["properties"]["published"].is_array(), "{item}");
    }
    let conteudos: Vec<&str> = items
        .iter()
        .map(|item| item["properties"]["content"][0].as_str().unwrap())
        .collect();
    assert_eq!(conteudos, vec!["Segunda nota.", "Primeira nota."]);
}

#[tokio::test]
async fn source_sem_url_respeita_limit_e_offset() {
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let addr = serve(store).await;

    let um = cria_nota(addr, &token, "Um.", "2026-12-19T10:00:00Z").await;
    let dois = cria_nota(addr, &token, "Dois.", "2026-12-20T10:00:00Z").await;
    let tres = cria_nota(addr, &token, "Três.", "2026-12-21T10:00:00Z").await;

    let pagina1 = items(&get_source(addr, &token, "&limit=2").await);
    assert_eq!(urls_dos(&pagina1), vec![tres.clone(), dois.clone()]);

    let pagina2 = items(&get_source(addr, &token, "&limit=2&offset=2").await);
    assert_eq!(urls_dos(&pagina2), vec![um.clone()]);
}

#[tokio::test]
async fn source_sem_url_exclui_apagados() {
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let addr = serve(store).await;

    let fica = cria_nota(addr, &token, "Fica.", "2026-12-20T10:00:00Z").await;
    let some = cria_nota(addr, &token, "Some.", "2026-12-21T10:00:00Z").await;

    let deleted = post_form(
        addr,
        Some(&bearer(&token)),
        &[("action", "delete"), ("url", &some)],
    )
    .await;
    assert_eq!(deleted.status, 204, "{}", deleted.body);

    let items = items(&get_source(addr, &token, "").await);
    assert_eq!(urls_dos(&items), vec![fica]);
}

#[tokio::test]
async fn fluxo_listar_buscar_e_editar_como_cliente_real() {
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let addr = serve(store).await;

    cria_nota(addr, &token, "Rascunho inicial.", "2026-12-21T10:00:00Z").await;

    // Descobre pela lista, busca pela URL do item, edita, confere.
    let items = items(&get_source(addr, &token, "").await);
    let url = urls_dos(&items).into_iter().next().unwrap();

    let source = get_source(addr, &token, &format!("&url={}", urlencode(&url))).await;
    assert_eq!(source.status, 200, "{}", source.body);
    assert_eq!(
        source.json()["properties"]["content"][0],
        "Rascunho inicial."
    );

    let updated = post_json(
        addr,
        Some(&bearer(&token)),
        &serde_json::json!({
            "action": "update",
            "url": url,
            "replace": { "content": ["Texto editado."] }
        }),
    )
    .await;
    assert_eq!(updated.status, 204, "{}", updated.body);

    let depois = get_source(addr, &token, &format!("&url={}", urlencode(&url))).await;
    assert_eq!(depois.json()["properties"]["content"][0], "Texto editado.");
}

#[tokio::test]
async fn source_sem_url_exige_escopo_post_write() {
    let store = store();
    let token = indieauth_token(&store, &["media:upload"]);
    let addr = serve(store).await;

    let resp = get_source(addr, &token, "").await;
    assert_eq!(resp.status, 403, "{}", resp.body);
}
