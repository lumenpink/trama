//! Backfeed fase 1 (#77, SPEC-032): o `POST /backfeed` recebe
//! reações de silo como um coletor real as empurraria — like
//! entra e renderiza; comentário nasce retido, só renderiza
//! depois da aprovação na moderação, com o link de origem;
//! reenvio não duplica; edição guarda a versão anterior;
//! remoção some da página mantendo o registro; escopo e
//! tenant errados são recusados.

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use trama_identity::SessionSigner;
use trama_server::{router_with_admin, GuardedFetcher};
use trama_storage_sqlite::{ActorProfile, SqliteStore};

const NOW: &str = "2026-12-22T12:00:00Z";
const BASE: &str = "https://lumen.pink";
const CLIENT: &str = "https://coletor.exemplo/";
const PASSWORD: &str = "senha-teste-123";

const INSTA_POST: &str = "https://www.instagram.com/p/DhEdk2Oj9uK/";
const MARIA: &str = "https://www.instagram.com/maria";
const COMENTARIO_URL: &str = "https://www.threads.net/@maria/post/DhExemplo1";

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

fn store_com_senha() -> SqliteStore {
    let store = store();
    trama_identity::set_initial_password(&store, PASSWORD, NOW).unwrap();
    store
}

fn token(store: &SqliteStore, scopes: &[&str]) -> String {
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
    // Com o assinador de sessão, o cliente admin existe — é por
    // ele que a aprovação da moderação acontece no teste.
    let signer = SessionSigner::from_secret(vec![9u8; 32]).unwrap();
    let app = router_with_admin(store, GuardedFetcher::new(), false, None, Some(signer));
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    addr
}

// ---- Cliente HTTP cru (mesmo padrão dos testes de micropub/admin) -----------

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
            .filter_map(|(_, value)| {
                let first = value.split(';').next()?;
                let (key, val) = first.split_once('=')?;
                (key.trim() == name).then(|| val.trim().to_string())
            })
            .next()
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
    headers: &[(&str, &str)],
    content_type: Option<&str>,
    body: &str,
) -> HttpResult {
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let mut raw_request =
        format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n");
    for (name, value) in headers {
        raw_request.push_str(&format!("{name}: {value}\r\n"));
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

fn hidden_value(html: &str, name: &str) -> Option<String> {
    let marker = format!("name=\"{name}\" value=\"");
    let start = html.find(&marker)? + marker.len();
    let end = html[start..].find('"')? + start;
    Some(html[start..end].to_string())
}

/// Login completo no admin: devolve o cookie de sessão.
async fn login(addr: std::net::SocketAddr) -> String {
    let page = request(addr, "GET", "/admin/login", &[], None, "").await;
    assert_eq!(page.status, 200, "{}", page.body);
    let csrf = hidden_value(&page.body, "csrf").expect("csrf no formulário de login");
    let csrf_cookie = page.cookie("trama_csrf").expect("cookie csrf");
    let cookie = format!("trama_csrf={csrf_cookie}");
    let result = request(
        addr,
        "POST",
        "/admin/login",
        &[("Cookie", &cookie)],
        Some("application/x-www-form-urlencoded"),
        &form_body(&[("password", PASSWORD), ("csrf", &csrf)]),
    )
    .await;
    assert_eq!(result.status, 303, "{}", result.body);
    let session = result.cookie("trama_session").expect("cookie de sessão");
    format!("trama_session={session}")
}

async fn session_csrf(addr: std::net::SocketAddr, cookie: &str) -> String {
    let page = request(
        addr,
        "GET",
        "/admin/compose",
        &[("Cookie", cookie)],
        None,
        "",
    )
    .await;
    assert_eq!(page.status, 200, "{}", page.body);
    hidden_value(&page.body, "csrf").expect("csrf de sessão no compositor")
}

// ---- O cenário --------------------------------------------------------------

/// Cria a entrada do Nemo via Micropub, com a cópia do Instagram
/// declarada — o alvo que o coletor conhece. Devolve a URL
/// canônica.
async fn cria_entrada_do_nemo(addr: std::net::SocketAddr, token: &str) -> String {
    let created = request(
        addr,
        "POST",
        "/micropub",
        &[("Authorization", &bearer(token))],
        Some("application/json"),
        &serde_json::json!({
            "type": ["h-entry"],
            "properties": {
                "content": ["Eu não resisto a nós dois."],
                "syndication": [INSTA_POST],
            }
        })
        .to_string(),
    )
    .await;
    assert_eq!(created.status, 201, "{}", created.body);
    created.header("Location").unwrap().to_string()
}

fn payload_like() -> serde_json::Value {
    serde_json::json!({
        "alvo": INSTA_POST,
        "fonte": "instagram",
        "tipo": "like",
        "autor": { "nome": "Maria", "url": MARIA },
        "publicado_em": "2026-12-17T15:04:05Z",
        "id_externo": "like-0001",
    })
}

fn payload_comentario(conteudo: &str) -> serde_json::Value {
    serde_json::json!({
        "alvo": INSTA_POST,
        "fonte": "instagram",
        "tipo": "comment",
        "autor": { "nome": "Maria", "url": MARIA },
        "conteudo": conteudo,
        "publicado_em": "2026-12-17T15:05:05Z",
        "id_externo": "comentario-0001",
        "url_origem": COMENTARIO_URL,
    })
}

async fn post_backfeed(
    addr: std::net::SocketAddr,
    token: &str,
    payload: &serde_json::Value,
) -> HttpResult {
    request(
        addr,
        "POST",
        "/backfeed",
        &[("Authorization", &bearer(token))],
        Some("application/json"),
        &payload.to_string(),
    )
    .await
}

async fn pagina_da_entrada(addr: std::net::SocketAddr, canonical: &str) -> String {
    let path = canonical.strip_prefix(BASE).unwrap_or(canonical);
    let page = request(addr, "GET", path, &[], None, "").await;
    assert_eq!(page.status, 200, "{}", page.body);
    page.body
}

/// Monta o cenário base: store (com clone de consulta), servidor
/// e a entrada do Nemo criada. Devolve (addr, consulta, canônica).
async fn cenario() -> (std::net::SocketAddr, SqliteStore, String) {
    let store = store_com_senha();
    let consulta = store.clone();
    let escrita = token(&store, &["post:write"]);
    let addr = serve(store).await;
    let canonical = cria_entrada_do_nemo(addr, &escrita).await;
    (addr, consulta, canonical)
}

#[tokio::test]
async fn like_entra_e_renderiza() {
    let (addr, _consulta, canonical) = cenario().await;
    let store_token = token(&_consulta, &["reactions:write"]);

    let resp = post_backfeed(addr, &store_token, &payload_like()).await;
    assert_eq!(resp.status, 201, "{}", resp.body);
    assert_eq!(resp.json()["status"], "stored");

    let html = pagina_da_entrada(addr, &canonical).await;
    assert!(html.contains("1 curtidas"), "{html}");
    assert!(html.contains("Maria"), "{html}");
    assert!(html.contains(MARIA), "{html}");
}

#[tokio::test]
async fn comentario_nasce_retido_e_renderiza_apos_aprovacao_com_link_de_origem() {
    let (addr, _consulta, canonical) = cenario().await;
    let escrita = token(&_consulta, &["reactions:write"]);

    let resp = post_backfeed(addr, &escrita, &payload_comentario("Que foto linda!")).await;
    assert_eq!(resp.status, 201, "{}", resp.body);
    let reaction_id = resp.json()["id"].as_str().unwrap().to_string();

    // Retido: a página pública não mostra nem o texto nem a conta.
    let html = pagina_da_entrada(addr, &canonical).await;
    assert!(!html.contains("Que foto linda!"), "{html}");
    assert!(html.contains("0 respostas"), "{html}");

    // Aprovação pela rota real da moderação, com sessão e CSRF.
    let cookie = login(addr).await;
    let csrf = session_csrf(addr, &cookie).await;
    let approve = request(
        addr,
        "POST",
        &format!("/admin/reactions/{reaction_id}/approve"),
        &[("Cookie", &cookie)],
        Some("application/x-www-form-urlencoded"),
        &form_body(&[("csrf", &csrf)]),
    )
    .await;
    assert_eq!(approve.status, 303, "{}", approve.body);

    let html = pagina_da_entrada(addr, &canonical).await;
    assert!(html.contains("Que foto linda!"), "{html}");
    assert!(html.contains("1 respostas"), "{html}");
    // O link de origem é o permalink do comentário no silo.
    assert!(
        html.contains(&format!("href=\"{COMENTARIO_URL}\"")),
        "{html}"
    );
}

#[tokio::test]
async fn reenvio_nao_duplica_e_edicao_guarda_a_versao_anterior() {
    let (addr, consulta, _canonical) = cenario().await;
    let escrita = token(&consulta, &["reactions:write"]);

    let primeiro = post_backfeed(addr, &escrita, &payload_comentario("Primeira versão.")).await;
    assert_eq!(primeiro.status, 201, "{}", primeiro.body);
    let reaction_id = primeiro.json()["id"].as_str().unwrap().to_string();

    // Reenvio idêntico: noop, mesmo id, sem versão nova.
    let de_novo = post_backfeed(addr, &escrita, &payload_comentario("Primeira versão.")).await;
    assert_eq!(de_novo.status, 200, "{}", de_novo.body);
    assert_eq!(de_novo.json()["status"], "noop");
    assert_eq!(de_novo.json()["id"], reaction_id);
    assert!(consulta
        .reaction_versions_of(&reaction_id)
        .unwrap()
        .is_empty());

    // Edição: atualiza o exibido e guarda a versão anterior.
    let editado = post_backfeed(addr, &escrita, &payload_comentario("Versão editada.")).await;
    assert_eq!(editado.status, 200, "{}", editado.body);
    assert_eq!(editado.json()["status"], "updated");
    assert_eq!(editado.json()["id"], reaction_id);

    let record = consulta
        .reaction_record_by_id(&reaction_id)
        .unwrap()
        .expect("a reação continua existindo");
    let atual = record.reaction.content_html.clone().unwrap_or_default();
    assert!(atual.contains("Versão editada."), "{atual}");

    let versoes = consulta.reaction_versions_of(&reaction_id).unwrap();
    assert_eq!(versoes.len(), 1, "{versoes:?}");
    let anterior = versoes[0].content_html.clone().unwrap_or_default();
    assert!(anterior.contains("Primeira versão."), "{anterior}");
}

#[tokio::test]
async fn remocao_some_da_pagina_mantendo_o_registro() {
    let (addr, consulta, canonical) = cenario().await;
    let escrita = token(&consulta, &["reactions:write"]);

    let like = post_backfeed(addr, &escrita, &payload_like()).await;
    assert_eq!(like.status, 201, "{}", like.body);
    let reaction_id = like.json()["id"].as_str().unwrap().to_string();
    let html = pagina_da_entrada(addr, &canonical).await;
    assert!(html.contains("1 curtidas"), "{html}");

    let remocao = post_backfeed(
        addr,
        &escrita,
        &serde_json::json!({
            "alvo": INSTA_POST,
            "fonte": "instagram",
            "id_externo": "like-0001",
            "removida": true,
        }),
    )
    .await;
    assert_eq!(remocao.status, 200, "{}", remocao.body);
    assert_eq!(remocao.json()["status"], "removed");

    let html = pagina_da_entrada(addr, &canonical).await;
    assert!(html.contains("0 curtidas"), "{html}");

    // O registro fica, como tombstone.
    let record = consulta
        .reaction_record_by_id(&reaction_id)
        .unwrap()
        .expect("o registro é mantido");
    assert!(record.is_tombstoned());
}

#[tokio::test]
async fn escopo_errado_e_token_de_outro_tenant_sao_recusados() {
    let (addr, consulta, _canonical) = cenario().await;

    // Token válido do tenant, sem o escopo: 403.
    let sem_escopo = token(&consulta, &["post:write"]);
    let resp = post_backfeed(addr, &sem_escopo, &payload_like()).await;
    assert_eq!(resp.status, 403, "{}", resp.body);
    assert_eq!(resp.json()["error"], "insufficient_scope");

    // Token de outro tenant (outra store): não autentica aqui.
    let outro_tenant = store();
    let token_alheio = token(&outro_tenant, &["reactions:write"]);
    let resp = post_backfeed(addr, &token_alheio, &payload_like()).await;
    assert_eq!(resp.status, 401, "{}", resp.body);

    // E nada foi gravado.
    let records = consulta.recent_reaction_records(10, None, true).unwrap();
    assert!(records.is_empty(), "{records:?}");
}

#[tokio::test]
async fn payload_invalido_e_alvo_inexistente_sao_erros_nomeados() {
    let (addr, consulta, _canonical) = cenario().await;
    let escrita = token(&consulta, &["reactions:write"]);

    // Tipo fora da v1.
    let mut tipo_ruim = payload_like();
    tipo_ruim["tipo"] = serde_json::json!("share");
    let resp = post_backfeed(addr, &escrita, &tipo_ruim).await;
    assert_eq!(resp.status, 400, "{}", resp.body);
    assert_eq!(resp.json()["error"], "invalid_request");

    // Comentário sem conteúdo.
    let mut sem_conteudo = payload_comentario("");
    sem_conteudo.as_object_mut().unwrap().remove("conteudo");
    let resp = post_backfeed(addr, &escrita, &sem_conteudo).await;
    assert_eq!(resp.status, 400, "{}", resp.body);
    assert_eq!(resp.json()["error"], "invalid_request");

    // Alvo sem entrada local.
    let mut alvo_ruim = payload_like();
    alvo_ruim["alvo"] = serde_json::json!("https://www.instagram.com/p/NAOEXISTE/");
    let resp = post_backfeed(addr, &escrita, &alvo_ruim).await;
    assert_eq!(resp.status, 404, "{}", resp.body);
    assert_eq!(resp.json()["error"], "not_found");
}
