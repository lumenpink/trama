//! Micropub — update, delete/undelete e `q=source` (#42,
//! SPEC-018): o ciclo de vida completo do post pela API, sobre o
//! MESMO miolo do painel (edição via `apply_draft`, exclusão pelo
//! caminho do Delete AP + soft delete, restauração pelo espelho
//! no storage). Criar → `q=source` confere → update muda a página
//! canônica → delete some das listagens mantendo o tombstone →
//! undelete restaura; escopo errado é 403 em todas as ações e
//! erro em URL inexistente é nomeado e sem efeito.

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use trama_server::{router_with_fetcher, GuardedFetcher};
use trama_storage_sqlite::{ActorProfile, SqliteStore};

const NOW: &str = "2026-12-15T12:00:00Z";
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

// ---- Cliente HTTP cru (mesmo padrão dos testes do #40) ---------------------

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

async fn q_source(addr: std::net::SocketAddr, token: &str, url: &str) -> HttpResult {
    let path = format!("/micropub?q=source&url={}", urlencode(url));
    request(addr, "GET", &path, Some(&bearer(token)), None, "").await
}

fn path_of(url: &str) -> &str {
    url.strip_prefix(BASE).unwrap_or(url)
}

/// Cria uma nota pelo Micropub e devolve a URL canônica dela.
async fn cria_nota(addr: std::net::SocketAddr, token: &str, content: &str) -> String {
    let created = post_form(
        addr,
        Some(&bearer(token)),
        &[
            ("h", "entry"),
            ("content", content),
            ("category[]", "teste"),
        ],
    )
    .await;
    assert_eq!(created.status, 201, "{}", created.body);
    created
        .header("location")
        .expect("201 sem Location")
        .to_string()
}

// ---- q=source -----------------------------------------------------------------

#[tokio::test]
async fn q_source_devolve_as_propriedades_do_post() {
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let addr = serve(store).await;
    let url = cria_nota(addr, &token, "Nota para consultar").await;

    let source = q_source(addr, &token, &url).await;
    assert_eq!(source.status, 200, "{}", source.body);
    let json = source.json();
    assert_eq!(json["type"], serde_json::json!(["h-entry"]));
    let properties = &json["properties"];
    assert_eq!(
        properties["content"],
        serde_json::json!(["Nota para consultar"])
    );
    assert_eq!(properties["category"], serde_json::json!(["teste"]));
    assert_eq!(properties["visibility"], serde_json::json!(["public"]));
    assert!(properties["published"][0].is_string(), "{}", source.body);
    // Note não tem nome: a propriedade não entra, como na criação.
    assert!(properties.get("name").is_none(), "{}", source.body);
}

#[tokio::test]
async fn q_source_sem_url_lista_vazia_sem_posts() {
    // Desde o #87 (SPEC-031), `q=source` sem `url` é a lista
    // das publicações: sem posts, a lista vem vazia — não é
    // mais erro.
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let addr = serve(store).await;

    let result = request(
        addr,
        "GET",
        "/micropub?q=source",
        Some(&bearer(&token)),
        None,
        "",
    )
    .await;
    assert_eq!(result.status, 200, "{}", result.body);
    assert_eq!(result.json()["items"], serde_json::json!([]));
}

#[tokio::test]
async fn q_source_de_url_inexistente_e_erro_nomeado() {
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let addr = serve(store).await;

    let result = q_source(addr, &token, &format!("{BASE}/notes/nao-existe")).await;
    assert_eq!(result.status, 400, "{}", result.body);
    let json = result.json();
    assert_eq!(json["error"], "invalid_request");
    assert!(
        json["error_description"]
            .as_str()
            .unwrap_or_default()
            .contains("não encontrado"),
        "{}",
        result.body
    );
}

// ---- Update -------------------------------------------------------------------

#[tokio::test]
async fn update_json_replace_e_add_muda_a_pagina_canonica() {
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let addr = serve(store.clone()).await;
    let url = cria_nota(addr, &token, "Conteúdo original").await;

    let updated = post_json(
        addr,
        Some(&bearer(&token)),
        &serde_json::json!({
            "action": "update",
            "url": url,
            "replace": { "content": ["Conteúdo editado"] },
            "add": { "category": ["nova-tag"] },
        }),
    )
    .await;
    // URL não muda (slug estável, como na edição do painel): 204.
    assert_eq!(updated.status, 204, "{}", updated.body);

    let page = get(addr, path_of(&url)).await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(page.body.contains("Conteúdo editado"), "{}", page.body);
    assert!(!page.body.contains("Conteúdo original"), "{}", page.body);

    let source = q_source(addr, &token, &url).await;
    let properties = &source.json()["properties"];
    assert_eq!(
        properties["content"],
        serde_json::json!(["Conteúdo editado"])
    );
    assert_eq!(
        properties["category"],
        serde_json::json!(["teste", "nova-tag"]),
        "add não anexou sem duplicar: {}",
        source.body
    );

    let entries = store.recent_entries(10).unwrap();
    assert_eq!(entries.len(), 1);
    assert!(entries[0].updated_at.is_some());
}

#[tokio::test]
async fn update_form_replace_funciona_e_url_nao_muda() {
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let addr = serve(store).await;
    let url = cria_nota(addr, &token, "Antes do form").await;

    let updated = post_form(
        addr,
        Some(&bearer(&token)),
        &[
            ("action", "update"),
            ("url", url.as_str()),
            ("replace[content]", "Depois do form"),
        ],
    )
    .await;
    assert_eq!(updated.status, 204, "{}", updated.body);

    let page = get(addr, path_of(&url)).await;
    assert!(page.body.contains("Depois do form"), "{}", page.body);
}

#[tokio::test]
async fn update_com_nome_vira_article_no_mesmo_endereco() {
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let addr = serve(store.clone()).await;
    let url = cria_nota(addr, &token, "Nota que vira artigo").await;

    let updated = post_json(
        addr,
        Some(&bearer(&token)),
        &serde_json::json!({
            "action": "update",
            "url": url,
            "replace": { "name": ["Agora tem título"] },
        }),
    )
    .await;
    assert_eq!(updated.status, 204, "{}", updated.body);

    // O tipo muda; o endereço, não (a coleção da URL é a do nascimento).
    let page = get(addr, path_of(&url)).await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(page.body.contains("Agora tem título"), "{}", page.body);
    let entries = store.recent_entries(10).unwrap();
    assert_eq!(entries[0].entry_type, trama_core::EntryType::Article);
    assert_eq!(entries[0].canonical_url, url);
}

#[tokio::test]
async fn update_delete_de_propriedade_e_de_valor() {
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let addr = serve(store).await;

    let created = post_json(
        addr,
        Some(&bearer(&token)),
        &serde_json::json!({
            "type": ["h-entry"],
            "properties": {
                "name": ["Com resumo"],
                "content": ["Corpo"],
                "summary": ["Um resumo"],
                "category": ["a", "b", "c"],
            },
        }),
    )
    .await;
    assert_eq!(created.status, 201, "{}", created.body);
    let url = created.header("location").unwrap().to_string();

    let updated = post_json(
        addr,
        Some(&bearer(&token)),
        &serde_json::json!({
            "action": "update",
            "url": url,
            "delete": { "category": ["b"] },
        }),
    )
    .await;
    assert_eq!(updated.status, 204, "{}", updated.body);
    let source = q_source(addr, &token, &url).await;
    assert_eq!(
        source.json()["properties"]["category"],
        serde_json::json!(["a", "c"])
    );

    let updated = post_json(
        addr,
        Some(&bearer(&token)),
        &serde_json::json!({
            "action": "update",
            "url": url,
            "delete": ["summary"],
        }),
    )
    .await;
    assert_eq!(updated.status, 204, "{}", updated.body);
    let source = q_source(addr, &token, &url).await;
    assert!(
        source.json()["properties"].get("summary").is_none(),
        "{}",
        source.body
    );
}

#[tokio::test]
async fn update_de_visibilidade_esconde_das_listagens() {
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let addr = serve(store).await;
    let url = cria_nota(addr, &token, "Nota que fica privada").await;

    let updated = post_json(
        addr,
        Some(&bearer(&token)),
        &serde_json::json!({
            "action": "update",
            "url": url,
            "replace": { "visibility": ["private"] },
        }),
    )
    .await;
    assert_eq!(updated.status, 204, "{}", updated.body);

    let home = get(addr, "/").await;
    assert!(
        !home.body.contains("Nota que fica privada"),
        "{}",
        home.body
    );
    // A vista de gestão continua enxergando o post.
    let source = q_source(addr, &token, &url).await;
    assert_eq!(source.status, 200, "{}", source.body);
    assert_eq!(
        source.json()["properties"]["visibility"],
        serde_json::json!(["private"])
    );
}

#[tokio::test]
async fn update_invalido_pelo_core_nao_grava_nada() {
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let addr = serve(store).await;
    let url = cria_nota(addr, &token, "Conteúdo que fica").await;

    // Esvaziar o corpo de uma note: o validador do core recusa.
    let updated = post_json(
        addr,
        Some(&bearer(&token)),
        &serde_json::json!({
            "action": "update",
            "url": url,
            "replace": { "content": [""] },
        }),
    )
    .await;
    assert_eq!(updated.status, 400, "{}", updated.body);
    assert_eq!(updated.json()["error"], "invalid_request");

    let source = q_source(addr, &token, &url).await;
    assert_eq!(
        source.json()["properties"]["content"],
        serde_json::json!(["Conteúdo que fica"])
    );
}

#[tokio::test]
async fn update_com_propriedade_desconhecida_e_erro_nomeado() {
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let addr = serve(store).await;
    let url = cria_nota(addr, &token, "Nota qualquer").await;

    let updated = post_json(
        addr,
        Some(&bearer(&token)),
        &serde_json::json!({
            "action": "update",
            "url": url,
            "replace": { "checkin": ["algum lugar"] },
        }),
    )
    .await;
    assert_eq!(updated.status, 400, "{}", updated.body);
    assert_eq!(updated.json()["error"], "invalid_request");
}

#[tokio::test]
async fn update_de_foto_com_alt_e_sem_alt() {
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let addr = serve(store).await;
    let url = cria_nota(addr, &token, "Nota que ganha foto").await;

    // Foto sem alt: o validador do core barra, como na criação.
    let updated = post_json(
        addr,
        Some(&bearer(&token)),
        &serde_json::json!({
            "action": "update",
            "url": url,
            "add": { "photo": ["https://exemplo.org/foto.jpg"] },
        }),
    )
    .await;
    assert_eq!(updated.status, 400, "{}", updated.body);
    assert_eq!(updated.json()["error"], "invalid_request");

    let updated = post_json(
        addr,
        Some(&bearer(&token)),
        &serde_json::json!({
            "action": "update",
            "url": url,
            "add": { "photo": [{ "value": "https://exemplo.org/foto.jpg", "alt": "Uma foto" }] },
        }),
    )
    .await;
    assert_eq!(updated.status, 204, "{}", updated.body);

    let source = q_source(addr, &token, &url).await;
    assert_eq!(
        source.json()["properties"]["photo"],
        serde_json::json!([{ "value": "https://exemplo.org/foto.jpg", "alt": "Uma foto" }]),
        "{}",
        source.body
    );
}

// ---- Delete / undelete ----------------------------------------------------------

#[tokio::test]
async fn ciclo_delete_undelete() {
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let addr = serve(store.clone()).await;
    let url = cria_nota(addr, &token, "Nota do ciclo").await;

    let deleted = post_form(
        addr,
        Some(&bearer(&token)),
        &[("action", "delete"), ("url", url.as_str())],
    )
    .await;
    assert_eq!(deleted.status, 204, "{}", deleted.body);

    // Some da página, da home, do feed e das leituras públicas…
    let page = get(addr, path_of(&url)).await;
    assert_eq!(page.status, 404, "{}", page.body);
    let home = get(addr, "/").await;
    assert!(!home.body.contains("Nota do ciclo"), "{}", home.body);
    let feed = get(addr, "/feed.json").await;
    assert!(!feed.body.contains("Nota do ciclo"), "{}", feed.body);
    assert!(store.recent_entries(10).unwrap().is_empty());
    assert!(store.entry_by_canonical_url(&url).unwrap().is_none());

    // …mas o tombstone fica: o q=source distingue excluído de inexistente.
    let source = q_source(addr, &token, &url).await;
    assert_eq!(source.status, 400, "{}", source.body);
    let json = source.json();
    assert_eq!(json["error"], "invalid_request");
    assert!(
        json["error_description"]
            .as_str()
            .unwrap_or_default()
            .contains("excluído"),
        "{}",
        source.body
    );

    // Undelete restaura tudo.
    let restored = post_json(
        addr,
        Some(&bearer(&token)),
        &serde_json::json!({ "action": "undelete", "url": url }),
    )
    .await;
    assert_eq!(restored.status, 204, "{}", restored.body);

    let page = get(addr, path_of(&url)).await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(page.body.contains("Nota do ciclo"), "{}", page.body);
    let home = get(addr, "/").await;
    assert!(home.body.contains("Nota do ciclo"), "{}", home.body);
    assert_eq!(store.recent_entries(10).unwrap().len(), 1);
}

#[tokio::test]
async fn acoes_em_post_excluido_e_em_inexistente_sao_erros_sem_efeito() {
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let addr = serve(store.clone()).await;
    let url = cria_nota(addr, &token, "Nota para excluir").await;
    let missing = format!("{BASE}/notes/nao-existe");

    // Undelete de post vivo: erro nomeado.
    let result = post_json(
        addr,
        Some(&bearer(&token)),
        &serde_json::json!({ "action": "undelete", "url": url }),
    )
    .await;
    assert_eq!(result.status, 400, "{}", result.body);
    assert_eq!(result.json()["error"], "invalid_request");

    // Ações sobre URL inexistente: erro nomeado, sem efeito.
    for action in ["update", "delete", "undelete"] {
        let mut payload = serde_json::json!({ "action": action, "url": missing });
        if action == "update" {
            payload["replace"] = serde_json::json!({ "content": ["x"] });
        }
        let result = post_json(addr, Some(&bearer(&token)), &payload).await;
        assert_eq!(result.status, 400, "{action}: {}", result.body);
        assert_eq!(result.json()["error"], "invalid_request");
    }
    assert_eq!(store.recent_entries(10).unwrap().len(), 1);

    // Exclui; repetir delete e tentar update dão o erro de excluído.
    let deleted = post_json(
        addr,
        Some(&bearer(&token)),
        &serde_json::json!({ "action": "delete", "url": url }),
    )
    .await;
    assert_eq!(deleted.status, 204, "{}", deleted.body);

    let again = post_json(
        addr,
        Some(&bearer(&token)),
        &serde_json::json!({ "action": "delete", "url": url }),
    )
    .await;
    assert_eq!(again.status, 400, "{}", again.body);
    assert!(
        again.json()["error_description"]
            .as_str()
            .unwrap_or_default()
            .contains("excluído"),
        "{}",
        again.body
    );

    let update = post_json(
        addr,
        Some(&bearer(&token)),
        &serde_json::json!({
            "action": "update",
            "url": url,
            "replace": { "content": ["não pode"] },
        }),
    )
    .await;
    assert_eq!(update.status, 400, "{}", update.body);
    assert!(
        update.json()["error_description"]
            .as_str()
            .unwrap_or_default()
            .contains("excluído"),
        "{}",
        update.body
    );
}

// ---- A régua nas ações -----------------------------------------------------------

#[tokio::test]
async fn escopo_errado_recebe_403_em_todas_as_acoes() {
    let store = store();
    let writer = indieauth_token(&store, &["post:write"]);
    let reader = indieauth_token(&store, &["media:upload"]);
    let addr = serve(store).await;
    let url = cria_nota(addr, &writer, "Nota protegida").await;

    let update = post_json(
        addr,
        Some(&bearer(&reader)),
        &serde_json::json!({
            "action": "update",
            "url": url,
            "replace": { "content": ["invasão"] },
        }),
    )
    .await;
    assert_eq!(update.status, 403, "{}", update.body);
    assert_eq!(update.json()["error"], "insufficient_scope");

    let delete = post_form(
        addr,
        Some(&bearer(&reader)),
        &[("action", "delete"), ("url", url.as_str())],
    )
    .await;
    assert_eq!(delete.status, 403, "{}", delete.body);

    let undelete = post_form(
        addr,
        Some(&bearer(&reader)),
        &[("action", "undelete"), ("url", url.as_str())],
    )
    .await;
    assert_eq!(undelete.status, 403, "{}", undelete.body);

    let source = q_source(addr, &reader, &url).await;
    assert_eq!(source.status, 403, "{}", source.body);
    assert_eq!(source.json()["error"], "insufficient_scope");
    assert_eq!(source.json()["scope"], "post:write");

    // E sem token, 401 — inclusive no q=source.
    let sem_token = request(
        addr,
        "GET",
        &format!("/micropub?q=source&url={}", urlencode(&url)),
        None,
        None,
        "",
    )
    .await;
    assert_eq!(sem_token.status, 401, "{}", sem_token.body);
    assert_eq!(sem_token.json()["error"], "invalid_token");

    // Nada mudou.
    let page = get(addr, path_of(&url)).await;
    assert!(page.body.contains("Nota protegida"), "{}", page.body);
}

#[tokio::test]
async fn action_desconhecida_e_erro_nomeado() {
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let addr = serve(store).await;
    let url = cria_nota(addr, &token, "Nota alvo").await;

    let result = post_form(
        addr,
        Some(&bearer(&token)),
        &[("action", "explode"), ("url", url.as_str())],
    )
    .await;
    assert_eq!(result.status, 400, "{}", result.body);
    assert_eq!(result.json()["error"], "invalid_request");
}
