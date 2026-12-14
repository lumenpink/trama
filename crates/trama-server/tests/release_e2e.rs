//! Prova de ponta a ponta da release 0.1.0 (ticket #14): DUAS instâncias
//! Trama completas — banco em arquivo, identidade real gerada pelo setup
//! (RSA próprio de cada uma), servidor HTTP real em portas distintas —
//! conversando entre si pelos protocolos da fatia, sem fixture de
//! assinatura e sem rede externa.
//!
//! O que troca de verdade aqui:
//! 1. A publica o primeiro post pelo compositor web (login + formulário).
//! 2. B segue A: o `Follow` sai pela fila de entrega real da B, assinado
//!    com a chave real da B; o inbox real da A verifica a assinatura
//!    contra o documento de actor servido pela B, grava a seguidora e
//!    devolve o `Accept` assinado, que a inbox da B registra.
//! 3. B curte o post da A com uma entrada `like` do próprio compositor;
//!    a atividade `Like` montada pelo adapter da B é entregue assinada
//!    ao inbox da A, que a agrega como reação `activity_pub`.
//! 4. B responde ao post da A com uma entrada `reply` do compositor; a
//!    saída IndieWeb da B descobre o endpoint webmention na página real
//!    da A e envia; a A busca a página real da B, confirma o link e
//!    agrega a resposta como reação `indie_web`.
//! 5. A página canônica do post na A mostra as duas reações.
//!
//! Como a prova roda sem abrir brecha no binário de produção: as duas
//! instâncias usam `base_url` em `127.0.0.1:<porta>` e o fetcher com
//! allowlist de teste (`GuardedFetcher::for_tests`, que só existe
//! injetado em teste) apontando exatamente para o endereço da outra
//! instância. O fetcher de produção (`GuardedFetcher::new`) continua
//! recusando IP privado — é o mesmo desenho dos testes do #7 e do #9.
//!
//! Lacuna declarada (ver laudo da release): o Trama 0.1.0 não tem
//! interface de "seguir remoto" nem de "interagir com post remoto" — a
//! entrega ActivityPub de publicação vai para as seguidoras. Por isso,
//! nos passos 2 e 3, quem escolhe o destinatário (a inbox da A) é este
//! procedimento de prova, usando a fila e o assinador reais da B
//! (`enqueue_accept` + `process_ap_due`, os mesmos do `Accept`). Todo o
//! resto — montar a atividade pelo adapter, assinar, entregar, verificar
//! do outro lado, agregar — é o código de produção das duas instâncias.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use trama_adapter_activitypub::entry_activity;
use trama_adapter_indieweb::JoajuRenderer;
use trama_core::{Protocol, ReactionType};
use trama_identity::{ApSigner, IdentitySetup, SessionSigner};
use trama_media::MediaStore;
use trama_server::{
    ap_profile_of, enqueue_accept, process_ap_due, process_due, router_with_media, GuardedFetcher,
};
use trama_storage_sqlite::{rfc3339_from_unix, SqliteStore};

const PASSWORD: &str = "senha-forte-123";
const POST_BODY: &str = "Primeiro post real do Trama: no ar, federando.";
const REPLY_BODY: &str = "Resposta real da instância B, via webmention.";

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn now() -> String {
    rfc3339_from_unix(now_unix())
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "trama-release-{name}-{}-{}",
        std::process::id(),
        now_unix()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

// ---- HTTP cru mínimo (mesmo desenho dos testes do #11) -------------------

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
    addr: SocketAddr,
    method: &str,
    path: &str,
    cookie: Option<&str>,
    body: Option<&str>,
) -> HttpResult {
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let mut raw = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n");
    if let Some(cookie) = cookie {
        raw.push_str(&format!("Cookie: {cookie}\r\n"));
    }
    if let Some(body) = body {
        raw.push_str("Content-Type: application/x-www-form-urlencoded\r\n");
        raw.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    raw.push_str("\r\n");
    if let Some(body) = body {
        raw.push_str(body);
    }
    stream.write_all(raw.as_bytes()).await.unwrap();
    let mut text = String::new();
    stream.read_to_string(&mut text).await.unwrap();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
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
    Some(html[start..end].to_string())
}

async fn login(addr: SocketAddr) -> String {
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

/// Publica uma entrada pelo compositor web de verdade e devolve o slug.
async fn compose(addr: SocketAddr, cookie: &str, fields: &[(&str, &str)]) -> u16 {
    let page = request(addr, "GET", "/admin/compose", Some(cookie), None).await;
    assert_eq!(page.status, 200, "{}", page.body);
    let csrf = hidden_value(&page.body, "csrf").expect("csrf do compositor");
    let mut all: Vec<(&str, &str)> = vec![("csrf", &csrf)];
    all.extend_from_slice(fields);
    let result = request(
        addr,
        "POST",
        "/admin/compose",
        Some(cookie),
        Some(&form_body(&all)),
    )
    .await;
    result.status
}

// ---- Uma instância Trama completa -----------------------------------------

struct Instance {
    store: SqliteStore,
    addr: SocketAddr,
    base_url: String,
    signer: ApSigner,
    fetcher: GuardedFetcher,
}

/// Roda as filas (webmention e ActivityPub) da instância uma vez.
async fn pump(instance: &Instance, owner: &str) {
    let _ = process_due(
        &instance.store,
        &instance.fetcher,
        &now(),
        now_unix(),
        owner,
    )
    .await;
    let _ = process_ap_due(
        &instance.store,
        &instance.fetcher,
        Some(&instance.signer),
        &now(),
        now_unix(),
        owner,
    )
    .await;
}

/// Bombeia as duas instâncias até a condição valer ou o prazo estourar.
async fn pump_until(
    a: &Instance,
    b: &Instance,
    timeout: Duration,
    mut condition: impl FnMut() -> bool,
) -> bool {
    let start = std::time::Instant::now();
    loop {
        if condition() {
            return true;
        }
        if start.elapsed() > timeout {
            return condition();
        }
        pump(a, "e2e-a").await;
        pump(b, "e2e-b").await;
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

#[tokio::test]
async fn duas_instancias_trama_conversam_de_verdade() {
    // Portas primeiro (a allowlist de cada fetcher aponta para a outra).
    let probe_a = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr_a = probe_a.local_addr().unwrap();
    drop(probe_a);
    let probe_b = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr_b = probe_b.local_addr().unwrap();
    drop(probe_b);

    // Rebind nas mesmas portas dentro de start_instance: para manter a
    // allowlist coerente, passamos o endereço já sorteado.
    let a = start_instance_at("a", "alice", addr_a, addr_b).await;
    let b = start_instance_at("b", "bia", addr_b, addr_a).await;

    let a_actor = format!("{}/ap/actor", a.base_url);
    let b_actor = format!("{}/ap/actor", b.base_url);
    let a_inbox = format!("{}/ap/inbox", a.base_url);

    // -- 1. A publica o primeiro post pelo compositor ----------------------
    let cookie_a = login(a.addr).await;
    let status = compose(
        a.addr,
        &cookie_a,
        &[
            ("entry_type", "note"),
            ("title", ""),
            ("body", POST_BODY),
            ("tags", ""),
            ("target", ""),
            ("visibility", "public"),
        ],
    )
    .await;
    assert_eq!(status, 303, "publicação pelo compositor");
    let post = a
        .store
        .recent_entries(10)
        .unwrap()
        .into_iter()
        .find(|entry| entry.body_markdown.contains("Primeiro post real"))
        .expect("post da A no banco da A");
    let post_url = post.canonical_url.clone();
    assert!(post_url.starts_with(&a.base_url), "{post_url}");

    // A página pública da A serve o post.
    let page = request(a.addr, "GET", &post_url[a.base_url.len()..], None, None).await;
    assert_eq!(page.status, 200);
    assert!(
        page.header("content-type")
            .map(|value| value.contains("text/html"))
            .unwrap_or(false),
        "página canônica é HTML"
    );
    assert!(page.body.contains("Primeiro post real"), "{}", page.body);

    // -- 2. B segue A: Follow assinado pela fila real da B ------------------
    let follow = json!({
        "@context": "https://www.w3.org/ns/activitystreams",
        "id": format!("{}/ap/follows/1", b.base_url),
        "type": "Follow",
        "actor": b_actor,
        "object": a_actor,
    });
    enqueue_accept(&b.store, &a_inbox, &follow, &now()).unwrap();
    let followed = pump_until(&a, &b, Duration::from_secs(60), || {
        a.store
            .followers(Some("accepted"))
            .map(|list| list.iter().any(|f| f.actor_uri == b_actor))
            .unwrap_or(false)
    })
    .await;
    assert!(followed, "A registra B como seguidora aceita");
    // O Accept da A volta assinado e a inbox da B o registra como
    // atividade processada (Accept de Follow nosso: registra e ignora).
    let accept_id = {
        let profile = ap_profile_of(&a.store).expect("perfil AP da A");
        let digest = {
            use sha2::Digest as _;
            let d = sha2::Sha256::digest(follow["id"].as_str().unwrap().as_bytes());
            d.iter()
                .take(8)
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        };
        format!("{}/ap/accepts/{digest}", profile.base())
    };
    let accepted = pump_until(&a, &b, Duration::from_secs(60), || {
        b.store.activity_processed(&accept_id).unwrap_or(false)
    })
    .await;
    assert!(accepted, "B recebe e registra o Accept da A ({accept_id})");

    // -- 3. B curte o post da A: Like do adapter da B, assinado -------------
    let cookie_b = login(b.addr).await;
    let status = compose(
        b.addr,
        &cookie_b,
        &[
            ("entry_type", "like"),
            ("title", ""),
            ("body", ""),
            ("tags", ""),
            ("target", &post_url),
            ("visibility", "public"),
        ],
    )
    .await;
    assert_eq!(status, 303, "like pelo compositor da B");
    let like_entry = b
        .store
        .recent_entries(10)
        .unwrap()
        .into_iter()
        .find(|entry| entry.interaction.like_of.first() == Some(&post_url))
        .expect("entrada like no banco da B");
    let b_profile = ap_profile_of(&b.store).expect("perfil AP da B");
    let like_activity = entry_activity(&b_profile, &like_entry, &JoajuRenderer)
        .unwrap()
        .expect("atividade Like do adapter da B");
    // Destinatário escolhido pelo procedimento (lacuna declarada no
    // cabeçalho): a entrega em si é fila + assinatura + fetcher reais.
    enqueue_accept(&b.store, &a_inbox, &like_activity, &now()).unwrap();
    let liked = pump_until(&a, &b, Duration::from_secs(60), || {
        a.store
            .reactions_for_entry(&post.id)
            .map(|list| {
                list.iter().any(|reaction| {
                    reaction.protocol == Protocol::ActivityPub
                        && reaction.reaction_type == ReactionType::Like
                })
            })
            .unwrap_or(false)
    })
    .await;
    assert!(liked, "A agrega o Like da B via ActivityPub");

    // -- 4. B responde via webmention ---------------------------------------
    let status = compose(
        b.addr,
        &cookie_b,
        &[
            ("entry_type", "reply"),
            ("title", ""),
            ("body", REPLY_BODY),
            ("tags", ""),
            ("target", &post_url),
            ("visibility", "public"),
        ],
    )
    .await;
    assert_eq!(status, 303, "reply pelo compositor da B");
    let replied = pump_until(&a, &b, Duration::from_secs(90), || {
        a.store
            .reactions_for_entry(&post.id)
            .map(|list| {
                list.iter().any(|reaction| {
                    reaction.protocol == Protocol::IndieWeb
                        && reaction.reaction_type == ReactionType::Reply
                })
            })
            .unwrap_or(false)
    })
    .await;
    if !replied {
        // Diagnóstico de falha: filas das duas pontas e a auditoria de
        // ingestão da A dizem em que elo a conversa parou.
        eprintln!("DIAG fila B: {:?}", b.store.queue_recent(20).unwrap());
        eprintln!("DIAG fila A: {:?}", a.store.queue_recent(20).unwrap());
        eprintln!(
            "DIAG auditoria A: {:?}",
            a.store.ingest_audit_recent(20).unwrap()
        );
    }
    assert!(replied, "A agrega a resposta da B via webmention");

    // -- 5. A página do post na A mostra as reações --------------------------
    let page = request(a.addr, "GET", &post_url[a.base_url.len()..], None, None).await;
    assert_eq!(page.status, 200);
    assert!(
        page.body.contains("Resposta real da instância B"),
        "página da A mostra a resposta da B:\n{}",
        page.body
    );

    // Evidência resumida para o laudo da release.
    let reactions = a.store.reactions_for_entry(&post.id).unwrap();
    eprintln!(
        "E2E release 0.1.0: post={} reações={}",
        post_url,
        reactions
            .iter()
            .map(|r| format!(
                "{:?}/{:?} de {}",
                r.protocol,
                r.reaction_type,
                r.actor.profile_url.as_deref().unwrap_or("?")
            ))
            .collect::<Vec<_>>()
            .join("; ")
    );
    let _ = Value::Null;
}

/// Sobe a instância num endereço já sorteado (a allowlist da outra
/// instância precisa conhecer a porta antes do setup).
async fn start_instance_at(
    name: &str,
    handle: &str,
    addr: SocketAddr,
    peer: SocketAddr,
) -> Instance {
    let base_url = format!("http://127.0.0.1:{}", addr.port());
    let dir = temp_dir(name);
    let store = SqliteStore::open(dir.join("trama.db")).unwrap();
    let secrets_dir = dir.join("secrets");
    let outcome = trama_identity::setup(
        &store,
        &secrets_dir,
        &IdentitySetup {
            handle: handle.into(),
            display_name: Some(format!("Instância {name}")),
            summary: None,
            base_url: base_url.clone(),
        },
        Some(PASSWORD),
        &now(),
    )
    .unwrap();
    assert!(outcome.created);
    let key_id = outcome.profile.ap_key_id.clone().expect("key id");
    let signer = ApSigner::load(key_id, &secrets_dir).unwrap();
    let session = SessionSigner::load_or_create(&secrets_dir).unwrap();
    let media = MediaStore::new(dir.join("media"));
    let fetcher = GuardedFetcher::for_tests([peer]);
    let router = router_with_media(
        store.clone(),
        fetcher.clone(),
        false,
        Some(signer.clone()),
        Some(session),
        Some(media),
    );
    let listener = tokio::net::TcpListener::bind(addr).await.unwrap();
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    Instance {
        store,
        addr,
        base_url,
        signer,
        fetcher,
    }
}
