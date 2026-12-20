//! ActivityPub entrada e entrega ponta a ponta sem rede externa
//! (ticket #9): uma fixture local faz o papel de instância remota —
//! documento de actor, inbox que captura o que recebe — com par RSA
//! próprio assinando como o Fediverso assina. A assinatura da nossa
//! entrega é **verificada do lado da fixture**, contra a chave pública
//! da operadora, do mesmo jeito que um Mastodon verificaria.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json};
use axum::routing::{get, post};
use axum::Router;
use rsa::pkcs1v15::{Signature, SigningKey};
use rsa::pkcs8::{EncodePublicKey, LineEnding};
use rsa::signature::{SignatureEncoding as _, Signer as _};
use rsa::{RsaPrivateKey, RsaPublicKey};
use serde_json::{json, Value};
use sha2::Sha256;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use trama_adapter_activitypub::{
    build_signing_string, digest_matches, entry_activity, format_http_date,
    format_signature_header, parse_signature_header, sha256_digest_header, verify_rsa_sha256,
};
use trama_adapter_indieweb::JoajuRenderer;
use trama_core::{
    EntryType, InteractionContext, Protocol, ReactionType, UniversalEntry, Visibility,
};
use trama_identity::ApSigner;
use trama_server::{
    ap_profile_of, enqueue_entry_delivery, process_ap_due, router_with_signer, ApOutcome,
    GuardedFetcher,
};
use trama_storage_sqlite::{ActorProfile, ApFollower, SqliteStore};

const OUR_ACTOR: &str = "https://lumen.pink/ap/actor";
const OUR_KEY_ID: &str = "https://lumen.pink/ap/actor#main-key";
const TARGET: &str = "https://lumen.pink/notes/ola";

// ---- Chaves (geradas uma vez: RSA em Rust puro é lento) -------------------

fn keypair(
    pem_slot: &'static OnceLock<(RsaPrivateKey, String)>,
) -> &'static (RsaPrivateKey, String) {
    pem_slot.get_or_init(|| {
        let private = RsaPrivateKey::new(&mut rand::rngs::OsRng, 2048).unwrap();
        let pem = RsaPublicKey::from(&private)
            .to_public_key_pem(LineEnding::LF)
            .unwrap();
        (private, pem)
    })
}

fn remote_key() -> &'static (RsaPrivateKey, String) {
    static KEY: OnceLock<(RsaPrivateKey, String)> = OnceLock::new();
    keypair(&KEY)
}

fn operator_key() -> &'static (RsaPrivateKey, String) {
    static KEY: OnceLock<(RsaPrivateKey, String)> = OnceLock::new();
    keypair(&KEY)
}

fn operator_signer() -> ApSigner {
    ApSigner::new(OUR_KEY_ID.to_string(), operator_key().0.clone()).unwrap()
}

// ---- Fixture: a "instância remota" ---------------------------------------

#[derive(Clone, Default)]
struct Captured {
    headers: Vec<(String, String)>,
    body: String,
}

#[derive(Clone)]
struct Remote {
    actor_doc: Value,
    captured: Arc<Mutex<Vec<Captured>>>,
    inbox_status: Arc<AtomicUsize>,
    actor_needs_signature: Arc<AtomicBool>,
}

impl Remote {
    fn captured(&self) -> Vec<Captured> {
        self.captured.lock().unwrap().clone()
    }
}

async fn remote_router() -> (Remote, SocketAddr) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");
    let actor_id = format!("{base}/users/maria");
    let remote = Remote {
        actor_doc: json!({
            "@context": ["https://www.w3.org/ns/activitystreams", "https://w3id.org/security/v1"],
            "id": actor_id,
            "type": "Person",
            "preferredUsername": "maria",
            "name": "Maria Remota",
            "url": format!("{base}/@maria"),
            "inbox": format!("{base}/inbox"),
            "outbox": format!("{base}/outbox"),
            "endpoints": { "sharedInbox": format!("{base}/inbox") },
            "publicKey": {
                "id": format!("{actor_id}#main-key"),
                "owner": actor_id,
                "publicKeyPem": remote_key().1,
            }
        }),
        captured: Arc::new(Mutex::new(Vec::new())),
        inbox_status: Arc::new(AtomicUsize::new(202)),
        actor_needs_signature: Arc::new(AtomicBool::new(false)),
    };
    let app = Router::new()
        .route(
            "/users/maria",
            get(
                |State(remote): State<Remote>, headers: HeaderMap| async move {
                    if remote.actor_needs_signature.load(Ordering::SeqCst)
                        && headers.get("signature").is_none()
                    {
                        return StatusCode::UNAUTHORIZED.into_response();
                    }
                    (
                        [(
                            header::CONTENT_TYPE,
                            "application/activity+json; charset=utf-8",
                        )],
                        Json(remote.actor_doc.clone()),
                    )
                        .into_response()
                },
            ),
        )
        .route(
            "/inbox",
            post(
                |State(remote): State<Remote>, headers: HeaderMap, body: String| async move {
                    let captured = headers
                        .iter()
                        .map(|(name, value)| {
                            (
                                name.as_str().to_ascii_lowercase(),
                                value.to_str().unwrap_or_default().to_string(),
                            )
                        })
                        .collect();
                    remote.captured.lock().unwrap().push(Captured {
                        headers: captured,
                        body,
                    });
                    StatusCode::from_u16(remote.inbox_status.load(Ordering::SeqCst) as u16)
                        .unwrap_or(StatusCode::ACCEPTED)
                },
            ),
        )
        .route(
            "/.well-known/webfinger",
            get(|State(remote): State<Remote>| async move {
                let actor_id = remote.actor_doc["id"].as_str().unwrap().to_string();
                Json(json!({
                    "subject": "acct:maria@remota.exemplo",
                    "links": [{
                        "rel": "self",
                        "type": "application/activity+json",
                        "href": actor_id,
                    }]
                }))
            }),
        )
        .with_state(remote.clone());
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (remote, addr)
}

fn actor_id(addr: SocketAddr) -> String {
    format!("http://{addr}/users/maria")
}

fn inbox_url(addr: SocketAddr) -> String {
    format!("http://{addr}/inbox")
}

// ---- Nosso lado ------------------------------------------------------------

fn entry(slug: &str) -> UniversalEntry {
    UniversalEntry {
        id: format!("id-{slug}"),
        slug: slug.into(),
        canonical_url: format!("https://lumen.pink/notes/{slug}"),
        entry_type: EntryType::Note,
        visibility: Visibility::Public,
        published_at: "2026-12-13T12:00:00Z".into(),
        updated_at: None,
        language: "pt-BR".into(),
        title: None,
        summary: None,
        body_markdown: "Olá, fediverso.".into(),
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
    }
}

fn our_store() -> SqliteStore {
    let store = SqliteStore::open_in_memory().unwrap();
    store
        .save_actor_profile(&ActorProfile {
            handle: "lumen".into(),
            display_name: Some("Lumen".into()),
            summary: None,
            avatar_url: None,
            base_url: "https://lumen.pink".into(),
            ap_actor_uri: Some(OUR_ACTOR.into()),
            ap_public_key_pem: Some(operator_key().1.clone()),
            ap_key_id: Some(OUR_KEY_ID.into()),
            ap_key_algorithm: Some("rsa_sha256".into()),
            extensions: json!({}),
            updated_at: "2026-12-13T12:00:00Z".into(),
        })
        .unwrap();
    store.save_entry(&entry("ola")).unwrap();
    store
}

async fn our_server(
    store: SqliteStore,
    fetcher: GuardedFetcher,
    signer: Option<ApSigner>,
) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = router_with_signer(store, fetcher, false, signer);
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    addr
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

fn now_rfc(unix: i64) -> String {
    trama_storage_sqlite::rfc3339_from_unix(unix)
}

// ---- Assinatura e HTTP cru, como um Mastodon faria -------------------------

/// Assina um POST de inbox com a chave dada e devolve os cabeçalhos.
fn signed_headers(
    key: &RsaPrivateKey,
    key_id: &str,
    path: &str,
    host: &str,
    body: &str,
    date_unix: i64,
) -> Vec<(String, String)> {
    let digest = sha256_digest_header(body.as_bytes());
    let date = format_http_date(date_unix);
    let signed = [
        "(request-target)".to_string(),
        "host".to_string(),
        "date".to_string(),
        "digest".to_string(),
    ];
    let values = |name: &str| match name {
        "host" => Some(host.to_string()),
        "date" => Some(date.clone()),
        "digest" => Some(digest.clone()),
        _ => None,
    };
    let signing = build_signing_string("post", path, &signed, &values).unwrap();
    let signature: Signature = SigningKey::<Sha256>::new(key.clone()).sign(signing.as_bytes());
    let signature_header = format_signature_header(
        key_id,
        &signed.iter().map(String::as_str).collect::<Vec<_>>(),
        &trama_adapter_activitypub::base64_encode(&signature.to_vec()),
    );
    vec![
        ("host".to_string(), host.to_string()),
        ("date".to_string(), date),
        ("digest".to_string(), digest),
        ("signature".to_string(), signature_header),
        (
            "content-type".to_string(),
            "application/activity+json".to_string(),
        ),
    ]
}

async fn post_raw(
    addr: SocketAddr,
    path: &str,
    headers: &[(String, String)],
    body: &str,
) -> (u16, String) {
    let mut request = format!("POST {path} HTTP/1.0\r\nContent-Length: {}\r\n", body.len());
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str("\r\n");
    request.push_str(body);
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).await.unwrap();
    let status: u16 = raw
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .unwrap_or(0);
    (status, raw)
}

/// POST assinado pela Maria (chave remota) ao nosso inbox.
async fn post_activity_signed(
    our_addr: SocketAddr,
    activity: &Value,
    date_unix: i64,
) -> (u16, String) {
    let body = activity.to_string();
    let host = format!("127.0.0.1:{}", our_addr.port());
    let headers = signed_headers(
        &remote_key().0,
        &format!("{}#main-key", activity["actor"].as_str().unwrap()),
        "/ap/inbox",
        &host,
        &body,
        date_unix,
    );
    post_raw(our_addr, "/ap/inbox", &headers, &body).await
}

fn follow_activity(remote_addr: SocketAddr, id: &str) -> Value {
    json!({
        "@context": "https://www.w3.org/ns/activitystreams",
        "id": id,
        "type": "Follow",
        "actor": actor_id(remote_addr),
        "object": OUR_ACTOR,
    })
}

/// Verifica a assinatura de uma entrega capturada, do lado de quem
/// recebeu, contra a chave pública da operadora — o teste de verdade.
fn verify_captured(captured: &Captured) {
    let get = |name: &str| {
        captured
            .headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.clone())
    };
    let parsed = parse_signature_header(&get("signature").expect("sem Signature"));
    assert_eq!(parsed.key_id.as_deref(), Some(OUR_KEY_ID));
    assert!(
        digest_matches(&get("digest").unwrap(), captured.body.as_bytes()),
        "digest da entrega não confere"
    );
    let signing = build_signing_string("post", "/inbox", &parsed.headers, &|name: &str| get(name))
        .expect("texto de assinatura");
    // PKCS#1 v1.5 é determinístico: re-assinar o texto reconstruído com
    // a chave da operadora tem que dar os mesmos bytes capturados.
    let resignada: Signature =
        SigningKey::<Sha256>::new(operator_key().0.clone()).sign(signing.as_bytes());
    assert_eq!(
        trama_adapter_activitypub::base64_encode(&resignada.to_vec()),
        parsed.signature.clone().unwrap(),
        "texto reconstruído difere do texto assinado"
    );
    assert!(
        verify_rsa_sha256(
            &operator_key().1,
            signing.as_bytes(),
            parsed.signature.as_deref().unwrap()
        ),
        "assinatura da entrega não verificou do lado remoto"
    );
}

// ---- Testes ------------------------------------------------------------------

#[tokio::test]
async fn follow_vira_seguidora_e_accept_sai_assinado_e_verificado() {
    let (remote, remote_addr) = remote_router().await;
    let store = our_store();
    let fetcher = GuardedFetcher::for_tests([remote_addr]);
    let signer = operator_signer();
    let our_addr = our_server(store.clone(), fetcher.clone(), Some(signer.clone())).await;

    let follow_id = format!("http://{remote_addr}/activities/follow-1");
    let (status, raw) = post_activity_signed(
        our_addr,
        &follow_activity(remote_addr, &follow_id),
        now_unix(),
    )
    .await;
    assert_eq!(status, 202, "{raw}");

    let followers = store.followers(Some("accepted")).unwrap();
    assert_eq!(followers.len(), 1);
    assert_eq!(followers[0].actor_uri, actor_id(remote_addr));
    assert_eq!(
        followers[0].shared_inbox_url.as_deref(),
        Some(inbox_url(remote_addr).as_str())
    );

    // O Accept está na fila; o worker entrega e a fixture confere a
    // assinatura como uma instância de verdade faria.
    let unix = now_unix();
    let outcomes = process_ap_due(
        &store,
        &fetcher,
        Some(&signer),
        &now_rfc(unix),
        unix,
        "teste",
    )
    .await;
    assert!(
        outcomes
            .iter()
            .any(|(_, outcome)| *outcome == ApOutcome::Delivered),
        "{outcomes:?}"
    );
    let captured = remote.captured();
    assert_eq!(captured.len(), 1);
    let accept: Value = serde_json::from_str(&captured[0].body).unwrap();
    assert_eq!(accept["type"], "Accept");
    assert_eq!(accept["object"]["id"], follow_id);
    verify_captured(&captured[0]);
}

#[tokio::test]
async fn entrega_de_create_assinada_verifica_do_outro_lado() {
    let (remote, remote_addr) = remote_router().await;
    let store = our_store();
    store
        .upsert_follower(&ApFollower {
            actor_uri: actor_id(remote_addr),
            inbox_url: inbox_url(remote_addr),
            shared_inbox_url: None,
            state: "accepted".to_string(),
            followed_at: "2026-12-13T12:00:00Z".to_string(),
            updated_at: "2026-12-13T12:00:00Z".to_string(),
        })
        .unwrap();
    let fetcher = GuardedFetcher::for_tests([remote_addr]);
    let signer = operator_signer();
    let profile = ap_profile_of(&store).unwrap();
    let post = entry("ola");
    let activity = entry_activity(&profile, &post, &JoajuRenderer)
        .unwrap()
        .unwrap();
    let unix = now_unix();
    let ids = enqueue_entry_delivery(&store, &post, &activity, &now_rfc(unix)).unwrap();
    assert_eq!(ids.len(), 1);

    let outcomes = process_ap_due(
        &store,
        &fetcher,
        Some(&signer),
        &now_rfc(unix),
        unix,
        "teste",
    )
    .await;
    assert_eq!(outcomes[0].1, ApOutcome::Delivered);
    let captured = remote.captured();
    assert_eq!(captured.len(), 1);
    let create: Value = serde_json::from_str(&captured[0].body).unwrap();
    assert_eq!(create["type"], "Create");
    assert_eq!(create["object"]["id"], TARGET);
    verify_captured(&captured[0]);
}

#[tokio::test]
async fn assinatura_adulterada_digest_errado_data_velha_e_bloqueio() {
    let (remote, remote_addr) = remote_router().await;
    let _ = &remote;
    let store = our_store();
    let fetcher = GuardedFetcher::for_tests([remote_addr]);
    let our_addr = our_server(store.clone(), fetcher, Some(operator_signer())).await;
    let follow = follow_activity(remote_addr, &format!("http://{remote_addr}/activities/f1"));
    let host = format!("127.0.0.1:{}", our_addr.port());

    // Corpo adulterado depois de assinar: o digest não confere mais.
    let body = follow.to_string();
    let headers = signed_headers(
        &remote_key().0,
        &format!("{}#main-key", actor_id(remote_addr)),
        "/ap/inbox",
        &host,
        &body,
        now_unix(),
    );
    let tampered = body.replace("Follow", "Follom");
    let (status, _) = post_raw(our_addr, "/ap/inbox", &headers, &tampered).await;
    assert_eq!(status, 401);

    // Assinatura de outra chave (a da operadora) em nome da Maria.
    let headers = signed_headers(
        &operator_key().0,
        &format!("{}#main-key", actor_id(remote_addr)),
        "/ap/inbox",
        &host,
        &body,
        now_unix(),
    );
    let (status, _) = post_raw(our_addr, "/ap/inbox", &headers, &body).await;
    assert_eq!(status, 401);

    // Data uma hora no passado: fora da janela, replay não entra.
    let (status, _) = post_activity_signed(our_addr, &follow, now_unix() - 3600).await;
    assert_eq!(status, 401);
    assert!(store.followers(None).unwrap().is_empty());

    // Ator bloqueado: nem com assinatura perfeita.
    store
        .block(
            "actor",
            &actor_id(remote_addr),
            Some("teste"),
            &now_rfc(now_unix()),
        )
        .unwrap();
    let (status, _) = post_activity_signed(our_addr, &follow, now_unix()).await;
    assert_eq!(status, 403);
    assert!(store.followers(None).unwrap().is_empty());
}

#[tokio::test]
async fn reply_like_announce_viram_reacoes_e_replay_nao_duplica() {
    let (_remote, remote_addr) = remote_router().await;
    let store = our_store();
    let fetcher = GuardedFetcher::for_tests([remote_addr]);
    let our_addr = our_server(store.clone(), fetcher, Some(operator_signer())).await;
    let base = format!("http://{remote_addr}");
    let actor = actor_id(remote_addr);

    let reply = json!({
        "@context": "https://www.w3.org/ns/activitystreams",
        "id": format!("{base}/activities/reply-1"),
        "type": "Create",
        "actor": actor,
        "published": "2026-12-13T15:00:00Z",
        "object": {
            "id": format!("{base}/statuses/1"),
            "type": "Note",
            "attributedTo": actor,
            "inReplyTo": TARGET,
            "content": "<p>Resposta remota.</p><script>alert(1)</script>",
            "published": "2026-12-13T15:00:00Z"
        }
    });
    let (status, raw) = post_activity_signed(our_addr, &reply, now_unix()).await;
    assert_eq!(status, 202, "{raw}");
    // Replay idêntico (a instância não viu o primeiro 202): não duplica.
    let (status, raw) = post_activity_signed(our_addr, &reply, now_unix()).await;
    assert_eq!(status, 202, "{raw}");

    let like = json!({
        "id": format!("{base}/activities/like-1"),
        "type": "Like",
        "actor": actor,
        "object": TARGET,
    });
    let (status, _) = post_activity_signed(our_addr, &like, now_unix()).await;
    assert_eq!(status, 202);
    let announce = json!({
        "id": format!("{base}/activities/announce-1"),
        "type": "Announce",
        "actor": actor,
        "object": TARGET,
    });
    let (status, _) = post_activity_signed(our_addr, &announce, now_unix()).await;
    assert_eq!(status, 202);

    // Resposta para alvo que não é nosso: 202 e descarte silencioso.
    let alheia = json!({
        "id": format!("{base}/activities/reply-2"),
        "type": "Create",
        "actor": actor,
        "object": {
            "id": format!("{base}/statuses/2"),
            "type": "Note",
            "attributedTo": actor,
            "inReplyTo": "https://lumen.pink/notes/inexistente",
            "content": "<p>para ninguém</p>"
        }
    });
    let (status, _) = post_activity_signed(our_addr, &alheia, now_unix()).await;
    assert_eq!(status, 202);

    let reactions = store.reactions_for_entry("id-ola").unwrap();
    assert_eq!(reactions.len(), 3, "{reactions:?}");
    let reply_reaction = reactions
        .iter()
        .find(|reaction| reaction.reaction_type == ReactionType::Reply)
        .unwrap();
    assert!(reply_reaction
        .content_html
        .as_deref()
        .unwrap()
        .contains("Resposta remota"));
    // Script de terceiro não sobrevive à sanitização.
    assert!(!reply_reaction
        .content_html
        .as_deref()
        .unwrap()
        .contains("<script"));
    assert_eq!(
        reply_reaction.actor.native_id.as_deref(),
        Some(actor.as_str())
    );
    assert!(reactions
        .iter()
        .any(|reaction| reaction.reaction_type == ReactionType::Like));
    assert!(reactions
        .iter()
        .any(|reaction| reaction.reaction_type == ReactionType::Repost));
    assert!(reactions
        .iter()
        .all(|reaction| reaction.protocol == Protocol::ActivityPub));
}

#[tokio::test]
async fn undo_follow_remove_e_delete_vira_tombstone() {
    let (_remote, remote_addr) = remote_router().await;
    let store = our_store();
    let fetcher = GuardedFetcher::for_tests([remote_addr]);
    let our_addr = our_server(store.clone(), fetcher, Some(operator_signer())).await;
    let base = format!("http://{remote_addr}");
    let actor = actor_id(remote_addr);
    let follow_id = format!("{base}/activities/follow-9");

    let (status, _) = post_activity_signed(
        our_addr,
        &follow_activity(remote_addr, &follow_id),
        now_unix(),
    )
    .await;
    assert_eq!(status, 202);
    assert_eq!(store.followers(None).unwrap().len(), 1);

    let undo = json!({
        "id": format!("{base}/activities/undo-9"),
        "type": "Undo",
        "actor": actor,
        "object": {
            "id": follow_id,
            "type": "Follow",
            "actor": actor,
            "object": OUR_ACTOR
        }
    });
    let (status, _) = post_activity_signed(our_addr, &undo, now_unix()).await;
    assert_eq!(status, 202);
    assert!(store.followers(None).unwrap().is_empty());

    // Reply entra; Delete do objeto apaga com tombstone.
    let object_id = format!("{base}/statuses/9");
    let reply = json!({
        "id": format!("{base}/activities/reply-9"),
        "type": "Create",
        "actor": actor,
        "object": {
            "id": object_id,
            "type": "Note",
            "attributedTo": actor,
            "inReplyTo": TARGET,
            "content": "<p>apaga eu</p>"
        }
    });
    let (status, _) = post_activity_signed(our_addr, &reply, now_unix()).await;
    assert_eq!(status, 202);
    assert_eq!(store.reactions_for_entry("id-ola").unwrap().len(), 1);

    let delete = json!({
        "id": format!("{base}/activities/delete-9"),
        "type": "Delete",
        "actor": actor,
        "object": { "id": object_id, "type": "Tombstone" }
    });
    let (status, _) = post_activity_signed(our_addr, &delete, now_unix()).await;
    assert_eq!(status, 202);
    assert!(store.reactions_for_entry("id-ola").unwrap().is_empty());
}

#[tokio::test]
async fn entrega_tenta_de_novo_em_5xx_e_morre_em_4xx() {
    let (remote, remote_addr) = remote_router().await;
    let store = our_store();
    store
        .upsert_follower(&ApFollower {
            actor_uri: actor_id(remote_addr),
            inbox_url: inbox_url(remote_addr),
            shared_inbox_url: None,
            state: "accepted".to_string(),
            followed_at: "2026-12-13T12:00:00Z".to_string(),
            updated_at: "2026-12-13T12:00:00Z".to_string(),
        })
        .unwrap();
    let fetcher = GuardedFetcher::for_tests([remote_addr]);
    let signer = operator_signer();
    let profile = ap_profile_of(&store).unwrap();
    let post = entry("ola");
    let activity = entry_activity(&profile, &post, &JoajuRenderer)
        .unwrap()
        .unwrap();
    let unix = now_unix();
    let ids = enqueue_entry_delivery(&store, &post, &activity, &now_rfc(unix)).unwrap();

    // 500: volta para a fila com backoff, sem morrer.
    remote.inbox_status.store(500, Ordering::SeqCst);
    let outcomes = process_ap_due(&store, &fetcher, Some(&signer), &now_rfc(unix), unix, "t").await;
    assert!(
        matches!(outcomes[0].1, ApOutcome::RetryScheduled(_)),
        "{outcomes:?}"
    );
    let item = store.queue_item(&ids[0]).unwrap().unwrap();
    assert_eq!(item.attempts, 1);
    assert!(item.next_retry_at.as_str() > now_rfc(unix).as_str());

    // Passado o backoff e com a inbox de volta, entrega.
    remote.inbox_status.store(202, Ordering::SeqCst);
    let depois = unix + 120;
    let outcomes = process_ap_due(
        &store,
        &fetcher,
        Some(&signer),
        &now_rfc(depois),
        depois,
        "t",
    )
    .await;
    assert_eq!(outcomes[0].1, ApOutcome::Delivered);
    assert_eq!(remote.captured().len(), 2);

    // 404: morte na primeira tentativa, sem retry infinito.
    let mut segundo = entry("ola");
    segundo.updated_at = Some("2026-12-13T13:00:00Z".to_string());
    let update = trama_adapter_activitypub::update_activity(&profile, &segundo, &JoajuRenderer)
        .unwrap()
        .unwrap();
    let ids = enqueue_entry_delivery(&store, &segundo, &update, &now_rfc(depois)).unwrap();
    remote.inbox_status.store(404, Ordering::SeqCst);
    let outcomes = process_ap_due(
        &store,
        &fetcher,
        Some(&signer),
        &now_rfc(depois),
        depois,
        "t",
    )
    .await;
    assert!(matches!(outcomes[0].1, ApOutcome::Dead(_)), "{outcomes:?}");
    let item = store.queue_item(&ids[0]).unwrap().unwrap();
    assert_eq!(item.status, trama_storage_sqlite::QueueStatus::Dead);
}

#[tokio::test]
async fn ssrf_em_actor_desconhecido_e_em_inbox_de_seguidora() {
    let (_remote, remote_addr) = remote_router().await;
    // Fetcher de PRODUÇÃO: nenhuma allowlist, nem a da fixture.
    let store = our_store();
    let our_addr = our_server(
        store.clone(),
        GuardedFetcher::new(),
        Some(operator_signer()),
    )
    .await;

    // Actor em 127.0.0.1:9 (ninguém ouvindo, e privado): a busca do
    // documento é barrada pela guarda e o inbox responde 401 sem gravar.
    let evil = json!({
        "id": "http://127.0.0.1:9/activities/follow-evil",
        "type": "Follow",
        "actor": "http://127.0.0.1:9/users/eve",
        "object": OUR_ACTOR,
    });
    let body = evil.to_string();
    let host = format!("127.0.0.1:{}", our_addr.port());
    let headers = signed_headers(
        &remote_key().0,
        "http://127.0.0.1:9/users/eve#main-key",
        "/ap/inbox",
        &host,
        &body,
        now_unix(),
    );
    let (status, _) = post_raw(our_addr, "/ap/inbox", &headers, &body).await;
    assert_eq!(status, 401);
    assert!(store.followers(None).unwrap().is_empty());

    // Seguidora com inbox apontando para dentro: entrega morre no
    // anti-SSRF sem conectar.
    let store2 = our_store();
    store2
        .upsert_follower(&ApFollower {
            actor_uri: actor_id(remote_addr),
            inbox_url: "http://127.0.0.1:9/inbox".to_string(),
            shared_inbox_url: None,
            state: "accepted".to_string(),
            followed_at: "2026-12-13T12:00:00Z".to_string(),
            updated_at: "2026-12-13T12:00:00Z".to_string(),
        })
        .unwrap();
    let profile = ap_profile_of(&store2).unwrap();
    let post = entry("ola");
    let activity = entry_activity(&profile, &post, &JoajuRenderer)
        .unwrap()
        .unwrap();
    let unix = now_unix();
    enqueue_entry_delivery(&store2, &post, &activity, &now_rfc(unix)).unwrap();
    let outcomes = process_ap_due(
        &store2,
        &GuardedFetcher::new(),
        Some(&operator_signer()),
        &now_rfc(unix),
        unix,
        "t",
    )
    .await;
    assert!(
        matches!(&outcomes[0].1, ApOutcome::Dead(erro) if erro.contains("anti-SSRF")),
        "{outcomes:?}"
    );
}

#[tokio::test]
async fn instancia_em_modo_seguro_recebe_fetch_assinado() {
    let (remote, remote_addr) = remote_router().await;
    remote.actor_needs_signature.store(true, Ordering::SeqCst);
    let store = our_store();
    let fetcher = GuardedFetcher::for_tests([remote_addr]);
    // Sem chave carregada, o fetch assinado não acontece e o Follow não
    // se verifica: primeiro com signer, que é o caminho que interessa.
    let our_addr = our_server(store.clone(), fetcher, Some(operator_signer())).await;
    let (status, raw) = post_activity_signed(
        our_addr,
        &follow_activity(
            remote_addr,
            &format!("http://{remote_addr}/activities/f-seguro"),
        ),
        now_unix(),
    )
    .await;
    assert_eq!(status, 202, "{raw}");
    assert_eq!(store.followers(Some("accepted")).unwrap().len(), 1);
}
