//! Cliente web da operadora (#11, SPEC-009): login, sessão, CSRF,
//! publicação enfileirando WM+AP, reply routing exclusivo e exclusão
//! com tombstone — tudo por HTTP de verdade, sem rede externa.

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use trama_core::{
    EntryType, InteractionContext, Protocol, ReactionActor, ReactionType, UniversalEntry,
    UniversalReaction, Visibility,
};
use trama_identity::SessionSigner;
use trama_server::{router_with_admin, GuardedFetcher};
use trama_storage_sqlite::{ActorProfile, ApFollower, RemoteActor, SqliteStore};

const NOW: &str = "2026-12-13T12:00:00Z";
const PASSWORD: &str = "senha-forte-123";

fn profile() -> ActorProfile {
    ActorProfile {
        handle: "lumen".into(),
        display_name: Some("Lumen".into()),
        summary: None,
        avatar_url: None,
        base_url: "https://lumen.pink".into(),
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

fn session_signer() -> SessionSigner {
    SessionSigner::from_secret(vec![9u8; 32]).unwrap()
}

/// Sobe o servidor de teste e devolve (store, endereço, assinador).
async fn serve(store: SqliteStore) -> (std::net::SocketAddr, SessionSigner) {
    let signer = session_signer();
    let router = router_with_admin(
        store,
        GuardedFetcher::new(),
        false,
        None,
        Some(signer.clone()),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    (addr, signer)
}

fn store_with_password() -> SqliteStore {
    let store = SqliteStore::open_in_memory().unwrap();
    store.save_actor_profile(&profile()).unwrap();
    trama_identity::set_initial_password(&store, PASSWORD, NOW).unwrap();
    store
}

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
            b' ' => out.push('+'),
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

/// Extrai o valor de um input hidden pelo nome, do HTML servido.
fn hidden_value(html: &str, name: &str) -> Option<String> {
    let marker = format!("name=\"{name}\" value=\"");
    let start = html.find(&marker)? + marker.len();
    let end = html[start..].find('"')? + start;
    Some(html[start..end].to_string())
}

/// Login completo: devolve o cookie de sessão.
async fn login(addr: std::net::SocketAddr) -> String {
    let page = request(addr, "GET", "/admin/login", None, None).await;
    assert_eq!(page.status, 200, "{}", page.body);
    let csrf = hidden_value(&page.body, "csrf").expect("csrf no formulário de login");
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

/// CSRF da sessão, lido de um formulário autenticado qualquer.
async fn session_csrf(addr: std::net::SocketAddr, cookie: &str) -> String {
    let page = request(addr, "GET", "/admin/compose", Some(cookie), None).await;
    assert_eq!(page.status, 200, "{}", page.body);
    hidden_value(&page.body, "csrf").expect("csrf de sessão no compositor")
}

#[tokio::test]
async fn login_errado_depois_certo_sessao_expirada_e_redirect() {
    let store = store_with_password();
    let (addr, signer) = serve(store).await;

    // Sem login, página autenticada redireciona para o login.
    let result = request(addr, "GET", "/admin", None, None).await;
    assert_eq!(result.status, 303);
    assert_eq!(result.header("location"), Some("/admin/login"));

    // Senha errada: 401 e nenhum cookie de sessão.
    let page = request(addr, "GET", "/admin/login", None, None).await;
    let csrf = hidden_value(&page.body, "csrf").unwrap();
    let csrf_cookie = page.cookie("trama_csrf").unwrap();
    let result = request(
        addr,
        "POST",
        "/admin/login",
        Some(&format!("trama_csrf={csrf_cookie}")),
        Some(&form_body(&[
            ("password", "senha-errada-123"),
            ("csrf", &csrf),
        ])),
    )
    .await;
    assert_eq!(result.status, 401);
    assert!(result.cookie("trama_session").is_none());

    // Senha certa: 303 para o painel, com cookie HttpOnly.
    let page = request(addr, "GET", "/admin/login", None, None).await;
    let csrf = hidden_value(&page.body, "csrf").unwrap();
    let csrf_cookie = page.cookie("trama_csrf").unwrap();
    let result = request(
        addr,
        "POST",
        "/admin/login",
        Some(&format!("trama_csrf={csrf_cookie}")),
        Some(&form_body(&[("password", PASSWORD), ("csrf", &csrf)])),
    )
    .await;
    assert_eq!(result.status, 303);
    let set_cookie = result
        .headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("set-cookie"))
        .map(|(_, v)| v.clone())
        .unwrap();
    assert!(set_cookie.contains("HttpOnly"), "{set_cookie}");
    assert!(set_cookie.contains("SameSite=Lax"), "{set_cookie}");
    let session = result.cookie("trama_session").unwrap();

    let painel = request(
        addr,
        "GET",
        "/admin",
        Some(&format!("trama_session={session}")),
        None,
    )
    .await;
    assert_eq!(painel.status, 200);
    assert!(painel.body.contains("Painel"), "{}", painel.body);

    // Sessão expirada (token emitido para 1970) não entra.
    let expired = signer.issue("operator", 1);
    let result = request(
        addr,
        "GET",
        "/admin",
        Some(&format!("trama_session={expired}")),
        None,
    )
    .await;
    assert_eq!(result.status, 303);
    assert_eq!(result.header("location"), Some("/admin/login"));
}

#[tokio::test]
async fn rate_limit_de_login_bloqueia_apos_cinco_falhas() {
    let store = store_with_password();
    let (addr, _signer) = serve(store).await;
    for _ in 0..5 {
        let page = request(addr, "GET", "/admin/login", None, None).await;
        let csrf = hidden_value(&page.body, "csrf").unwrap();
        let csrf_cookie = page.cookie("trama_csrf").unwrap();
        let result = request(
            addr,
            "POST",
            "/admin/login",
            Some(&format!("trama_csrf={csrf_cookie}")),
            Some(&form_body(&[
                ("password", "senha-errada-123"),
                ("csrf", &csrf),
            ])),
        )
        .await;
        assert_eq!(result.status, 401);
    }
    // Nem a senha certa entra com a janela cheia.
    let page = request(addr, "GET", "/admin/login", None, None).await;
    let csrf = hidden_value(&page.body, "csrf").unwrap();
    let csrf_cookie = page.cookie("trama_csrf").unwrap();
    let result = request(
        addr,
        "POST",
        "/admin/login",
        Some(&format!("trama_csrf={csrf_cookie}")),
        Some(&form_body(&[("password", PASSWORD), ("csrf", &csrf)])),
    )
    .await;
    assert_eq!(result.status, 429);
}

#[tokio::test]
async fn publicar_note_enfileira_webmention_e_activitypub() {
    let store = store_with_password();
    store
        .upsert_follower(&ApFollower {
            actor_uri: "https://remote.example/users/maria".into(),
            inbox_url: "https://remote.example/inbox".into(),
            shared_inbox_url: None,
            state: "accepted".into(),
            followed_at: NOW.into(),
            updated_at: NOW.into(),
        })
        .unwrap();
    let store_clone = store.clone();
    let (addr, _signer) = serve(store).await;
    let cookie = login(addr).await;

    // Sem CSRF, o compositor recusa.
    let result = request(
        addr,
        "POST",
        "/admin/compose",
        Some(&cookie),
        Some(&form_body(&[
            ("entry_type", "note"),
            ("body", "Primeiro post com [link](https://exemplo.org/post)"),
            ("visibility", "public"),
        ])),
    )
    .await;
    assert_eq!(result.status, 403);

    let csrf = session_csrf(addr, &cookie).await;
    let result = request(
        addr,
        "POST",
        "/admin/compose",
        Some(&cookie),
        Some(&form_body(&[
            ("csrf", &csrf),
            ("entry_type", "note"),
            ("body", "Primeiro post com [link](https://exemplo.org/post)"),
            ("visibility", "public"),
        ])),
    )
    .await;
    assert_eq!(result.status, 303, "{}", result.body);

    let entries = store_clone.recent_entries(10).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].entry_type, EntryType::Note);
    assert_eq!(entries[0].visibility, Visibility::Public);

    let queue = store_clone.queue_recent(20).unwrap();
    assert!(
        queue
            .iter()
            .any(|item| item.destination == "webmention-out:https://exemplo.org/post"),
        "{queue:?}"
    );
    assert!(
        queue
            .iter()
            .any(|item| item.protocol == Protocol::ActivityPub
                && item
                    .destination
                    .starts_with("ap:https://remote.example/inbox#")),
        "{queue:?}"
    );

    // A página pública serve a nota recém-publicada. Desde o #80 o
    // slug corta no primeiro ponto — aqui, o do domínio dentro do
    // link em Markdown — e para em "primeiro-post-com-link-https-exemplo".
    let public = request(
        addr,
        "GET",
        "/notes/primeiro-post-com-link-https-exemplo",
        None,
        None,
    )
    .await;
    assert_eq!(public.status, 200, "{}", public.body);
}

#[tokio::test]
async fn responder_reacao_ap_enfileira_so_activitypub() {
    let store = store_with_password();
    let entry = UniversalEntry {
        id: "entrada-alvo".into(),
        slug: "alvo".into(),
        canonical_url: "https://lumen.pink/notes/alvo".into(),
        entry_type: EntryType::Note,
        visibility: Visibility::Public,
        published_at: NOW.into(),
        updated_at: None,
        language: "pt-BR".into(),
        title: None,
        summary: None,
        body_markdown: "Post alvo.".into(),
        tags: vec![],
        wikilinks: vec![],
        attachments: vec![],
        interaction: InteractionContext::default(),
        location: None,
        metadata: Default::default(),
        author: None,
        content_warning: None,
        syndicated: vec![],
        extensions: Default::default(),
    };
    store.save_entry(&entry).unwrap();
    let reaction = UniversalReaction {
        id: "reacao-ap-1".into(),
        entry_id: entry.id.clone(),
        protocol: Protocol::ActivityPub,
        external_id: "https://remote.example/notes/1".into(),
        reaction_type: ReactionType::Reply,
        actor: ReactionActor {
            native_id: Some("https://remote.example/users/maria".into()),
            name: Some("Maria".into()),
            ..Default::default()
        },
        content_html: Some("<p>Que legal!</p>".into()),
        parent_reaction_id: None,
        created_at: NOW.into(),
        ingested_at: NOW.into(),
    };
    store.upsert_reaction(&reaction).unwrap();
    store
        .upsert_remote_actor(&RemoteActor {
            actor_uri: "https://remote.example/users/maria".into(),
            inbox_url: "https://remote.example/users/maria/inbox".into(),
            shared_inbox_url: Some("https://remote.example/inbox".into()),
            public_key_pem: "-----BEGIN PUBLIC KEY-----\nfake\n-----END PUBLIC KEY-----".into(),
            public_key_id: None,
            name: Some("Maria".into()),
            handle: Some("@maria@remote.example".into()),
            profile_url: None,
            avatar_url: None,
            fetched_at: NOW.into(),
            updated_at: NOW.into(),
        })
        .unwrap();
    let store_clone = store.clone();
    let (addr, _signer) = serve(store).await;
    let cookie = login(addr).await;

    // A caixa da entrada mostra a reação e o formulário de resposta.
    let inbox = request(
        addr,
        "GET",
        "/admin/inbox/entrada-alvo",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(inbox.status, 200, "{}", inbox.body);
    assert!(inbox.body.contains("Maria"), "{}", inbox.body);
    let csrf = hidden_value(&inbox.body, "csrf").unwrap();

    let result = request(
        addr,
        "POST",
        "/admin/reactions/reacao-ap-1/reply",
        Some(&cookie),
        Some(&form_body(&[
            ("csrf", &csrf),
            ("body", "Obrigada pelo comentario"),
        ])),
    )
    .await;
    assert_eq!(result.status, 303, "{}", result.body);

    // A resposta existe localmente como reply…
    let entries = store_clone.recent_entries(10).unwrap();
    let reply = entries
        .iter()
        .find(|e| e.entry_type == EntryType::Reply)
        .expect("reply gravada");
    assert_eq!(
        reply.interaction.in_reply_to,
        vec!["https://remote.example/notes/1".to_string()]
    );
    // …e a fila tem exatamente um item dela: AP, na inbox pessoal.
    // Nada de webmention — responder não cruza a rede de origem.
    let queue = store_clone.queue_recent(20).unwrap();
    let mine: Vec<_> = queue
        .iter()
        .filter(|item| item.entry_id.as_deref() == Some(reply.id.as_str()))
        .collect();
    assert_eq!(mine.len(), 1, "{queue:?}");
    assert_eq!(mine[0].protocol, Protocol::ActivityPub);
    assert!(
        mine[0]
            .destination
            .starts_with("ap:https://remote.example/users/maria/inbox#"),
        "{}",
        mine[0].destination
    );
    assert!(
        !queue
            .iter()
            .any(|item| item.destination.starts_with("webmention-out:")),
        "{queue:?}"
    );
}

#[tokio::test]
async fn excluir_gera_tombstone_e_delete_activitypub() {
    let store = store_with_password();
    store
        .upsert_follower(&ApFollower {
            actor_uri: "https://remote.example/users/maria".into(),
            inbox_url: "https://remote.example/inbox".into(),
            shared_inbox_url: None,
            state: "accepted".into(),
            followed_at: NOW.into(),
            updated_at: NOW.into(),
        })
        .unwrap();
    let mut entry = UniversalEntry {
        id: "entrada-apagar".into(),
        slug: "apagar".into(),
        canonical_url: "https://lumen.pink/notes/apagar".into(),
        entry_type: EntryType::Note,
        visibility: Visibility::Public,
        published_at: NOW.into(),
        updated_at: None,
        language: "pt-BR".into(),
        title: None,
        summary: None,
        body_markdown: "Vai sair.".into(),
        tags: vec![],
        wikilinks: vec![],
        attachments: vec![],
        interaction: InteractionContext::default(),
        location: None,
        metadata: Default::default(),
        author: None,
        content_warning: None,
        syndicated: vec![],
        extensions: Default::default(),
    };
    store.save_entry(&entry).unwrap();
    entry.body_markdown = "editado".into();
    let store_clone = store.clone();
    let (addr, _signer) = serve(store).await;
    let cookie = login(addr).await;

    let edit = request(
        addr,
        "GET",
        "/admin/entries/apagar/edit",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(edit.status, 200, "{}", edit.body);
    let csrf = hidden_value(&edit.body, "csrf").unwrap();

    // Confirmação errada não apaga.
    let result = request(
        addr,
        "POST",
        "/admin/entries/apagar/delete",
        Some(&cookie),
        Some(&form_body(&[("csrf", &csrf), ("confirm", "outro")])),
    )
    .await;
    assert_eq!(result.status, 422);
    assert!(store_clone.entry_by_slug("apagar").unwrap().is_some());

    let result = request(
        addr,
        "POST",
        "/admin/entries/apagar/delete",
        Some(&cookie),
        Some(&form_body(&[("csrf", &csrf), ("confirm", "apagar")])),
    )
    .await;
    assert_eq!(result.status, 303, "{}", result.body);
    assert!(store_clone.entry_by_slug("apagar").unwrap().is_none());

    let public = request(addr, "GET", "/notes/apagar", None, None).await;
    assert_eq!(public.status, 404);

    let queue = store_clone.queue_recent(20).unwrap();
    assert!(
        queue
            .iter()
            .any(|item| item.protocol == Protocol::ActivityPub
                && item.payload_json.contains("\"type\":\"Delete\"")),
        "{queue:?}"
    );
}

#[tokio::test]
async fn rascunho_nao_enfileira_nada_e_saude_mostra_fila() {
    let store = store_with_password();
    let store_clone = store.clone();
    let (addr, _signer) = serve(store).await;
    let cookie = login(addr).await;
    let csrf = session_csrf(addr, &cookie).await;
    let result = request(
        addr,
        "POST",
        "/admin/compose",
        Some(&cookie),
        Some(&form_body(&[
            ("csrf", &csrf),
            ("entry_type", "note"),
            ("body", "Rascunho com [link](https://exemplo.org/post)"),
            ("visibility", "public"),
            ("draft", "1"),
        ])),
    )
    .await;
    assert_eq!(result.status, 303, "{}", result.body);
    let entries = store_clone.recent_entries(10).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].visibility, Visibility::Private);
    assert!(store_clone.queue_recent(10).unwrap().is_empty());

    // Sem login, a saúde também redireciona; com login, mostra a fila.
    let result = request(addr, "GET", "/admin/health", None, None).await;
    assert_eq!(result.status, 303);
    let health = request(addr, "GET", "/admin/health", Some(&cookie), None).await;
    assert_eq!(health.status, 200);
    assert!(
        health.body.contains("Saúde da federação"),
        "{}",
        health.body
    );
    assert!(health.body.contains("pending"), "{}", health.body);
}
