//! Micropub — reações próprias (#43, SPEC-019): reply, like,
//! repost e bookmark criados pelo `POST /micropub` (form e JSON)
//! sobre o MESMO miolo do compositor do painel
//! (`compose::create_entry`). Cada reação nasce como entrada com
//! URL canônica na coleção do tipo, carrega o alvo no campo certo
//! do `InteractionContext`, e dispara os efeitos que o tipo já
//! tem: webmention de saída para o alvo, atividade AP para
//! reply/like/repost — e nenhuma atividade AP para o bookmark,
//! que não federa. Validação é a do core: reply sem corpo e
//! reação sem alvo voltam `400` e não criam nada.

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use trama_core::{EntryType, Protocol};
use trama_server::{router_with_fetcher, GuardedFetcher};
use trama_storage_sqlite::{ActorProfile, ApFollower, QueueItem, SqliteStore};

const NOW: &str = "2026-12-14T12:00:00Z";
const BASE: &str = "https://lumen.pink";
const CLIENT: &str = "https://cliente.exemplo/";
const FOLLOWER_INBOX: &str = "https://remote.example/inbox";

fn profile() -> ActorProfile {
    ActorProfile {
        handle: "lumen".into(),
        display_name: Some("Lumen".into()),
        summary: None,
        avatar_url: None,
        base_url: BASE.into(),
        ap_actor_uri: Some("https://lumen.pink/ap/actor".into()),
        ap_public_key_pem: Some(
            "-----BEGIN PUBLIC KEY-----\nfake\n-----END PUBLIC KEY-----".into(),
        ),
        ap_key_id: Some("https://lumen.pink/ap/actor#main-key".into()),
        ap_key_algorithm: Some("rsa_sha256".into()),
        extensions: serde_json::json!({}),
        updated_at: NOW.into(),
    }
}

/// Loja com perfil e uma seguidora aceita: é ela quem faz as
/// entregas ActivityPub aparecerem na fila quando o tipo federa.
fn store() -> SqliteStore {
    let store = SqliteStore::open_in_memory().unwrap();
    store.save_actor_profile(&profile()).unwrap();
    store
        .upsert_follower(&ApFollower {
            actor_uri: "https://remote.example/users/maria".into(),
            inbox_url: FOLLOWER_INBOX.into(),
            shared_inbox_url: None,
            state: "accepted".into(),
            followed_at: NOW.into(),
            updated_at: NOW.into(),
        })
        .unwrap();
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

// ---- Cliente HTTP cru (mesmo padrão dos testes do #40) --------------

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

fn path_of(url: &str) -> &str {
    url.strip_prefix(BASE).unwrap_or(url)
}

/// Os itens da fila que nasceram de uma entrada.
fn queue_of(store: &SqliteStore, entry_id: &str) -> Vec<QueueItem> {
    store
        .queue_recent(50)
        .unwrap()
        .into_iter()
        .filter(|item| item.entry_id.as_deref() == Some(entry_id))
        .collect()
}

/// Exige exatamente um item de webmention de saída para o alvo.
fn assert_webmention_queued(store: &SqliteStore, entry_id: &str, target: &str) {
    let queue = queue_of(store, entry_id);
    let mentions: Vec<_> = queue
        .iter()
        .filter(|item| item.protocol == Protocol::IndieWeb)
        .collect();
    assert_eq!(mentions.len(), 1, "{queue:?}");
    assert_eq!(mentions[0].destination, format!("webmention-out:{target}"));
}

/// Exige exatamente um item ActivityPub e devolve a atividade.
fn assert_ap_queued(store: &SqliteStore, entry_id: &str) -> serde_json::Value {
    let queue = queue_of(store, entry_id);
    let deliveries: Vec<_> = queue
        .iter()
        .filter(|item| item.protocol == Protocol::ActivityPub)
        .collect();
    assert_eq!(deliveries.len(), 1, "{queue:?}");
    assert!(
        deliveries[0]
            .destination
            .starts_with(&format!("ap:{FOLLOWER_INBOX}#")),
        "{}",
        deliveries[0].destination
    );
    serde_json::from_str(&deliveries[0].payload_json).unwrap()
}

// ---- Reply ---------------------------------------------------------------

#[tokio::test]
async fn reply_por_form_cria_entrada_canonica_e_enfileira_efeitos() {
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let addr = serve(store.clone()).await;
    let target = "https://remote.example/posts/1";

    let created = post_form(
        addr,
        Some(&bearer(&token)),
        &[
            ("h", "entry"),
            ("in-reply-to", target),
            ("content", "Resposta por form ao post"),
        ],
    )
    .await;
    assert_eq!(created.status, 201, "{}", created.body);
    let location = created.header("location").expect("201 sem Location");
    assert_eq!(
        location,
        format!("{BASE}/replies/resposta-por-form-ao-post")
    );

    let page = get(addr, path_of(location)).await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(
        page.body.contains("Resposta por form ao post"),
        "{}",
        page.body
    );
    assert!(
        page.body.contains("u-in-reply-to"),
        "página sem o link de resposta: {}",
        page.body
    );
    assert!(page.body.contains(target), "{}", page.body);

    let entries = store.recent_entries(10).unwrap();
    assert_eq!(entries.len(), 1);
    let entry = &entries[0];
    assert_eq!(entry.entry_type, EntryType::Reply);
    assert_eq!(entry.interaction.in_reply_to, vec![target.to_string()]);

    assert_webmention_queued(&store, &entry.id, target);
    let activity = assert_ap_queued(&store, &entry.id);
    assert_eq!(activity["type"], "Create");
    assert_eq!(activity["object"]["inReplyTo"], target);
}

#[tokio::test]
async fn reply_por_json_com_name_continua_reply() {
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let addr = serve(store.clone()).await;
    let target = "https://remote.example/posts/2";

    let created = post_json(
        addr,
        Some(&bearer(&token)),
        &serde_json::json!({
            "type": ["h-entry"],
            "properties": {
                "name": ["Titulo da resposta"],
                "content": ["Corpo da resposta em JSON."],
                "in-reply-to": [target],
            },
        }),
    )
    .await;
    assert_eq!(created.status, 201, "{}", created.body);
    let location = created.header("location").expect("201 sem Location");
    // O `name` não transforma a resposta em article: quem manda
    // no tipo é a interação, como no compositor do painel.
    assert_eq!(location, format!("{BASE}/replies/titulo-da-resposta"));

    let entries = store.recent_entries(10).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].entry_type, EntryType::Reply);
    assert_eq!(entries[0].title.as_deref(), Some("Titulo da resposta"));
    assert_eq!(entries[0].interaction.in_reply_to, vec![target.to_string()]);
}

// ---- Like, repost, bookmark ------------------------------------------------

#[tokio::test]
async fn like_por_form_cria_entrada_e_atividade_like() {
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let addr = serve(store.clone()).await;
    let target = "https://remote.example/posts/3";

    let created = post_form(
        addr,
        Some(&bearer(&token)),
        &[("h", "entry"), ("like-of", target)],
    )
    .await;
    assert_eq!(created.status, 201, "{}", created.body);
    let location = created.header("location").expect("201 sem Location");
    assert!(
        location.starts_with(&format!("{BASE}/likes/")),
        "Location fora da coleção de likes: {location}"
    );

    let page = get(addr, path_of(location)).await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(page.body.contains("u-like-of"), "{}", page.body);
    assert!(page.body.contains(target), "{}", page.body);

    let entries = store.recent_entries(10).unwrap();
    assert_eq!(entries.len(), 1);
    let entry = &entries[0];
    assert_eq!(entry.entry_type, EntryType::Like);
    assert_eq!(entry.interaction.like_of, vec![target.to_string()]);

    assert_webmention_queued(&store, &entry.id, target);
    let activity = assert_ap_queued(&store, &entry.id);
    assert_eq!(activity["type"], "Like");
    assert_eq!(activity["object"], target);
}

#[tokio::test]
async fn like_por_json_cria_entrada_like() {
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let addr = serve(store.clone()).await;
    let target = "https://remote.example/posts/4";

    let created = post_json(
        addr,
        Some(&bearer(&token)),
        &serde_json::json!({
            "type": ["h-entry"],
            "properties": { "like-of": [target] },
        }),
    )
    .await;
    assert_eq!(created.status, 201, "{}", created.body);
    let location = created.header("location").expect("201 sem Location");
    assert!(
        location.starts_with(&format!("{BASE}/likes/")),
        "Location fora da coleção de likes: {location}"
    );

    let entries = store.recent_entries(10).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].entry_type, EntryType::Like);
    assert_eq!(entries[0].interaction.like_of, vec![target.to_string()]);
}

#[tokio::test]
async fn repost_por_json_cria_entrada_e_atividade_announce() {
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let addr = serve(store.clone()).await;
    let target = "https://remote.example/posts/5";

    let created = post_json(
        addr,
        Some(&bearer(&token)),
        &serde_json::json!({
            "type": ["h-entry"],
            "properties": { "repost-of": [target] },
        }),
    )
    .await;
    assert_eq!(created.status, 201, "{}", created.body);
    let location = created.header("location").expect("201 sem Location");
    assert!(
        location.starts_with(&format!("{BASE}/reposts/")),
        "Location fora da coleção de reposts: {location}"
    );

    let page = get(addr, path_of(location)).await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(page.body.contains("u-repost-of"), "{}", page.body);

    let entries = store.recent_entries(10).unwrap();
    assert_eq!(entries.len(), 1);
    let entry = &entries[0];
    assert_eq!(entry.entry_type, EntryType::Repost);
    assert_eq!(entry.interaction.repost_of, vec![target.to_string()]);

    assert_webmention_queued(&store, &entry.id, target);
    let activity = assert_ap_queued(&store, &entry.id);
    assert_eq!(activity["type"], "Announce");
    assert_eq!(activity["object"], target);
}

#[tokio::test]
async fn repost_por_form_cria_entrada_repost() {
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let addr = serve(store.clone()).await;
    let target = "https://remote.example/posts/6";

    let created = post_form(
        addr,
        Some(&bearer(&token)),
        &[("h", "entry"), ("repost-of", target)],
    )
    .await;
    assert_eq!(created.status, 201, "{}", created.body);

    let entries = store.recent_entries(10).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].entry_type, EntryType::Repost);
    assert_eq!(entries[0].interaction.repost_of, vec![target.to_string()]);
}

#[tokio::test]
async fn bookmark_por_form_enfileira_webmention_mas_nao_federa() {
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let addr = serve(store.clone()).await;
    let target = "https://remote.example/posts/7";

    let created = post_form(
        addr,
        Some(&bearer(&token)),
        &[("h", "entry"), ("bookmark-of", target)],
    )
    .await;
    assert_eq!(created.status, 201, "{}", created.body);
    let location = created.header("location").expect("201 sem Location");
    assert!(
        location.starts_with(&format!("{BASE}/bookmarks/")),
        "Location fora da coleção de bookmarks: {location}"
    );

    let page = get(addr, path_of(location)).await;
    assert_eq!(page.status, 200, "{}", page.body);
    assert!(page.body.contains("u-bookmark-of"), "{}", page.body);
    assert!(page.body.contains(target), "{}", page.body);

    let entries = store.recent_entries(10).unwrap();
    assert_eq!(entries.len(), 1);
    let entry = &entries[0];
    assert_eq!(entry.entry_type, EntryType::Bookmark);
    assert_eq!(entry.interaction.bookmark_of, vec![target.to_string()]);

    // A webmention de saída sai; ActivityPub, não — bookmark
    // não federa, decisão fechada do adapter.
    assert_webmention_queued(&store, &entry.id, target);
    let queue = queue_of(&store, &entry.id);
    assert!(
        !queue
            .iter()
            .any(|item| item.protocol == Protocol::ActivityPub),
        "bookmark gerou item ActivityPub: {queue:?}"
    );
}

#[tokio::test]
async fn bookmark_por_json_cria_entrada_bookmark() {
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let addr = serve(store.clone()).await;
    let target = "https://remote.example/posts/8";

    let created = post_json(
        addr,
        Some(&bearer(&token)),
        &serde_json::json!({
            "type": ["h-entry"],
            "properties": { "bookmark-of": [target] },
        }),
    )
    .await;
    assert_eq!(created.status, 201, "{}", created.body);

    let entries = store.recent_entries(10).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].entry_type, EntryType::Bookmark);
    assert_eq!(entries[0].interaction.bookmark_of, vec![target.to_string()]);
}

// ---- Vários alvos e conflito ------------------------------------------------

#[tokio::test]
async fn varios_alvos_da_mesma_familia_sao_preservados() {
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let addr = serve(store.clone()).await;
    let one = "https://remote.example/posts/9";
    let two = "https://remote.example/posts/10";

    let created = post_form(
        addr,
        Some(&bearer(&token)),
        &[("h", "entry"), ("like-of", one), ("like-of", two)],
    )
    .await;
    assert_eq!(created.status, 201, "{}", created.body);

    let entries = store.recent_entries(10).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(
        entries[0].interaction.like_of,
        vec![one.to_string(), two.to_string()]
    );
    // Um item de webmention por alvo (a leitura da fila é do
    // mais novo para o mais antigo; o que importa é o conjunto).
    let queue = queue_of(&store, &entries[0].id);
    let mut destinations: Vec<String> = queue
        .iter()
        .filter(|item| item.protocol == Protocol::IndieWeb)
        .map(|item| item.destination.clone())
        .collect();
    destinations.sort();
    let mut expected = vec![
        format!("webmention-out:{one}"),
        format!("webmention-out:{two}"),
    ];
    expected.sort();
    assert_eq!(destinations, expected, "{queue:?}");
}

#[tokio::test]
async fn duas_familias_de_interacao_sao_conflito_e_nao_criam() {
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let addr = serve(store.clone()).await;

    let result = post_form(
        addr,
        Some(&bearer(&token)),
        &[
            ("h", "entry"),
            ("in-reply-to", "https://remote.example/posts/11"),
            ("like-of", "https://remote.example/posts/11"),
            ("content", "Isto é resposta ou curtida?"),
        ],
    )
    .await;
    assert_eq!(result.status, 400, "{}", result.body);
    assert_eq!(result.json()["error"], "invalid_request");

    let result = post_json(
        addr,
        Some(&bearer(&token)),
        &serde_json::json!({
            "type": ["h-entry"],
            "properties": {
                "content": ["Também não"],
                "repost-of": ["https://remote.example/posts/12"],
                "bookmark-of": ["https://remote.example/posts/12"],
            },
        }),
    )
    .await;
    assert_eq!(result.status, 400, "{}", result.body);
    assert_eq!(result.json()["error"], "invalid_request");

    assert!(
        store.recent_entries(10).unwrap().is_empty(),
        "conflito de interação criou algo"
    );
}

// ---- Validação do core -------------------------------------------------------

#[tokio::test]
async fn reply_sem_corpo_e_400_e_nao_cria() {
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let addr = serve(store.clone()).await;

    let result = post_form(
        addr,
        Some(&bearer(&token)),
        &[
            ("h", "entry"),
            ("in-reply-to", "https://remote.example/posts/13"),
        ],
    )
    .await;
    assert_eq!(result.status, 400, "{}", result.body);
    let json = result.json();
    assert_eq!(json["error"], "invalid_request");
    assert!(
        json["error_description"]
            .as_str()
            .is_some_and(|text| text.contains("body_markdown")),
        "descrição sem a mensagem do validador: {}",
        result.body
    );
    assert!(store.recent_entries(10).unwrap().is_empty());
}

#[tokio::test]
async fn reply_sem_alvo_e_400_e_nao_cria() {
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let addr = serve(store.clone()).await;

    // JSON com corpo mas sem `in-reply-to` utilizável: a
    // propriedade vem vazia, e vazio não é alvo.
    let result = post_json(
        addr,
        Some(&bearer(&token)),
        &serde_json::json!({
            "type": ["h-entry"],
            "properties": {
                "content": ["Resposta para ninguém."],
                "in-reply-to": [""],
            },
        }),
    )
    .await;
    assert_eq!(result.status, 400, "{}", result.body);
    assert_eq!(result.json()["error"], "invalid_request");
    assert!(store.recent_entries(10).unwrap().is_empty());
}

#[tokio::test]
async fn like_sem_alvo_e_400_e_nao_cria() {
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let addr = serve(store.clone()).await;

    // `like-of` vazio com corpo: sem a tradução da interação,
    // isto viraria uma nota comum — com ela, é um like sem alvo.
    let result = post_form(
        addr,
        Some(&bearer(&token)),
        &[
            ("h", "entry"),
            ("like-of", ""),
            ("content", "Texto qualquer"),
        ],
    )
    .await;
    assert_eq!(result.status, 400, "{}", result.body);
    let json = result.json();
    assert_eq!(json["error"], "invalid_request");
    assert!(
        json["error_description"]
            .as_str()
            .is_some_and(|text| text.contains("like_of")),
        "descrição sem a mensagem do validador: {}",
        result.body
    );
    assert!(store.recent_entries(10).unwrap().is_empty());
}

// ---- A régua e a descoberta ---------------------------------------------------

#[tokio::test]
async fn reacao_sem_token_401_e_com_outro_escopo_403() {
    let store = store();
    let other = indieauth_token(&store, &["media:upload"]);
    let addr = serve(store).await;
    let target = "https://remote.example/posts/14";

    let result = post_form(addr, None, &[("h", "entry"), ("like-of", target)]).await;
    assert_eq!(result.status, 401, "{}", result.body);
    assert_eq!(result.json()["error"], "invalid_token");

    let result = post_form(
        addr,
        Some(&bearer(&other)),
        &[("h", "entry"), ("like-of", target)],
    )
    .await;
    assert_eq!(result.status, 403, "{}", result.body);
    assert_eq!(result.json()["error"], "insufficient_scope");
}

#[tokio::test]
async fn q_config_anuncia_os_tipos_de_reacao() {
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
    let config = result.json();
    let types: Vec<&str> = config["post-types"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item["type"].as_str())
                .collect()
        })
        .unwrap_or_default();
    for expected in ["reply", "like", "repost", "bookmark"] {
        assert!(
            types.contains(&expected),
            "post-types sem {expected}: {}",
            result.body
        );
    }
}
