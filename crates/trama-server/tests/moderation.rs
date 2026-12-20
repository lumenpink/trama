//! Moderação operável pela cliente (#13, SPEC-011): bloquear ator e
//! domínio com efeitos retroativos, silenciar sem apagar, remover
//! reação com motivo no diário, aprovar/rejeitar seguidora pendente
//! com Accept/Reject enfileirados — tudo por HTTP de verdade.

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use trama_core::{
    EntryType, IncomingReactionCandidate, InteractionContext, Protocol, ReactionActor,
    ReactionType, UniversalEntry, UniversalReaction, Visibility,
};
use trama_identity::SessionSigner;
use trama_server::{
    router_with_admin, DiscardReason, GuardedFetcher, IngestOutcome, ReactionIngestor,
};
use trama_storage_sqlite::{ActorProfile, ApFollower, QueueItem, QueueStatus, SqliteStore};

const NOW: &str = "2026-12-13T13:00:00Z";
const PASSWORD: &str = "senha-forte-123";
const MARIA: &str = "https://mastodon.exemplo/users/maria";
const EVA: &str = "https://pendente.exemplo/users/eva";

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

async fn serve(store: SqliteStore) -> std::net::SocketAddr {
    let signer = SessionSigner::from_secret(vec![9u8; 32]).unwrap();
    let router = router_with_admin(store, GuardedFetcher::new(), false, None, Some(signer));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    addr
}

fn base_store() -> SqliteStore {
    let store = SqliteStore::open_in_memory().unwrap();
    store.save_actor_profile(&profile()).unwrap();
    trama_identity::set_initial_password(&store, PASSWORD, NOW).unwrap();
    store
}

fn entry(id: &str, slug: &str) -> UniversalEntry {
    UniversalEntry {
        id: id.into(),
        slug: slug.into(),
        canonical_url: format!("https://lumen.pink/notes/{slug}"),
        entry_type: EntryType::Note,
        visibility: Visibility::Public,
        published_at: NOW.into(),
        updated_at: None,
        language: "pt-BR".into(),
        title: None,
        summary: None,
        body_markdown: "post da casa".into(),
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

fn reaction(id: &str, external_id: &str, native_id: &str, content: &str) -> UniversalReaction {
    UniversalReaction {
        id: id.into(),
        entry_id: "e1".into(),
        protocol: Protocol::ActivityPub,
        external_id: external_id.into(),
        reaction_type: ReactionType::Reply,
        actor: ReactionActor {
            native_id: Some(native_id.into()),
            name: None,
            handle: None,
            profile_url: None,
            avatar_url: None,
        },
        content_html: Some(content.into()),
        parent_reaction_id: None,
        created_at: NOW.into(),
        ingested_at: NOW.into(),
    }
}

struct HttpResult {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl HttpResult {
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

fn hidden_value(html: &str, name: &str) -> Option<String> {
    let marker = format!("name=\"{name}\" value=\"");
    let start = html.find(&marker)? + marker.len();
    let end = html[start..].find('"')? + start;
    Some(html[start..end].to_string())
}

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

async fn session_csrf(addr: std::net::SocketAddr, cookie: &str) -> String {
    let page = request(addr, "GET", "/admin/moderation", Some(cookie), None).await;
    assert_eq!(page.status, 200, "{}", page.body);
    hidden_value(&page.body, "csrf").expect("csrf de sessão na moderação")
}

async fn post_form(
    addr: std::net::SocketAddr,
    cookie: &str,
    path: &str,
    fields: &[(&str, &str)],
) -> HttpResult {
    request(addr, "POST", path, Some(cookie), Some(&form_body(fields))).await
}

fn candidato(external_id: &str, native_id: &str) -> IncomingReactionCandidate {
    IncomingReactionCandidate {
        protocol: Protocol::ActivityPub,
        external_id: external_id.into(),
        target_identifiers: vec!["https://lumen.pink/notes/nota".into()],
        parent_external_id: None,
        reaction_type: ReactionType::Reply,
        actor: ReactionActor {
            native_id: Some(native_id.into()),
            name: None,
            handle: None,
            profile_url: None,
            avatar_url: None,
        },
        raw_content_html: Some("<p>de novo</p>".into()),
        created_at: NOW.into(),
        raw_payload: None,
    }
}

#[tokio::test]
async fn moderacao_exige_login() {
    let store = base_store();
    let addr = serve(store).await;
    let page = request(addr, "GET", "/admin/moderation", None, None).await;
    assert_eq!(page.status, 303);
}

#[tokio::test]
async fn bloquear_ator_some_com_as_reacoes_barra_ingestao_e_desbloquear_nao_ressuscita() {
    let store = base_store();
    store.save_entry(&entry("e1", "nota")).unwrap();
    store
        .upsert_reaction(&reaction(
            "r1",
            "https://mastodon.exemplo/statuses/1",
            MARIA,
            "<p>spam da maria</p>",
        ))
        .unwrap();
    store
        .upsert_reaction(&reaction(
            "r2",
            "https://boa.exemplo/statuses/2",
            "https://boa.exemplo/users/joao",
            "<p>oi da boa</p>",
        ))
        .unwrap();
    let addr = serve(store.clone()).await;
    let cookie = login(addr).await;
    let csrf = session_csrf(addr, &cookie).await;

    let blocked = post_form(
        addr,
        &cookie,
        "/admin/moderation/block",
        &[
            ("csrf", &csrf),
            ("kind", "actor"),
            ("value", MARIA),
            ("reason", "spam"),
        ],
    )
    .await;
    assert_eq!(blocked.status, 303, "{}", blocked.body);

    // Some da caixa unificada viva: a página pública da entrada e a
    // consulta do #10 não a mostram mais; a da outra instância fica.
    let public = request(addr, "GET", "/notes/nota", None, None).await;
    assert!(!public.body.contains("spam da maria"), "{}", public.body);
    assert!(public.body.contains("oi da boa"), "{}", public.body);
    let unified =
        trama_server::unified_inbox(&store, "e1", trama_server::InboxFilter::default()).unwrap();
    assert_eq!(unified.total_live, 1);
    // Na visão de auditoria da operadora ela continua, marcada como
    // tombstone — sumir da caixa não é apagar o registro (#11).
    let inbox = request(addr, "GET", "/admin/inbox/e1", Some(&cookie), None).await;
    assert!(
        inbox.body.contains("excluída (tombstone)"),
        "{}",
        inbox.body
    );
    // E virou tombstone no storage, não sumiu do registro.
    let record = store.reaction_record_by_id("r1").unwrap().unwrap();
    assert!(record.is_tombstoned());

    // Ingestão nova dela é descartada pelo pipeline (mesma blocklist).
    let outcome = ReactionIngestor::new(&store)
        .ingest(
            &candidato("https://mastodon.exemplo/statuses/3", MARIA),
            NOW,
        )
        .unwrap();
    assert_eq!(outcome, IngestOutcome::Discarded(DiscardReason::Blocked));

    // A página de moderação mostra a ação no diário.
    let page = request(addr, "GET", "/admin/moderation", Some(&cookie), None).await;
    assert!(page.body.contains("block_actor"), "{}", page.body);
    assert!(page.body.contains("spam"), "{}", page.body);

    // Desbloquear libera ingestão nova, mas não ressuscita o tombstone.
    let csrf = session_csrf(addr, &cookie).await;
    let unblocked = post_form(
        addr,
        &cookie,
        "/admin/moderation/unblock",
        &[("csrf", &csrf), ("kind", "actor"), ("value", MARIA)],
    )
    .await;
    assert_eq!(unblocked.status, 303);
    let outcome = ReactionIngestor::new(&store)
        .ingest(
            &candidato("https://mastodon.exemplo/statuses/1", MARIA),
            NOW,
        )
        .unwrap();
    assert_eq!(
        outcome,
        IngestOutcome::Discarded(DiscardReason::Tombstoned),
        "a reação tombstoneada não volta nem depois do desbloqueio"
    );
    let outcome = ReactionIngestor::new(&store)
        .ingest(
            &candidato("https://mastodon.exemplo/statuses/4", MARIA),
            NOW,
        )
        .unwrap();
    assert!(matches!(outcome, IngestOutcome::Stored { .. }));
}

#[tokio::test]
async fn bloquear_dominio_cancela_entregas_pendentes_para_ele() {
    let store = base_store();
    store.save_entry(&entry("e1", "nota")).unwrap();
    let item = |id: &str, destination: &str| QueueItem {
        id: id.into(),
        entry_id: Some("e1".into()),
        protocol: Protocol::ActivityPub,
        destination: destination.into(),
        payload_json: "{}".into(),
        status: QueueStatus::Pending,
        attempts: 0,
        next_retry_at: NOW.into(),
        lease_until: None,
        lease_owner: None,
        last_error: None,
        created_at: NOW.into(),
        updated_at: NOW.into(),
    };
    store
        .enqueue(&item(
            "q1",
            "ap:https://spam.exemplo/inbox#https://lumen.pink/ap/activities/1",
        ))
        .unwrap();
    store
        .enqueue(&item(
            "q2",
            "ap:https://boa.exemplo/inbox#https://lumen.pink/ap/activities/1",
        ))
        .unwrap();
    let addr = serve(store.clone()).await;
    let cookie = login(addr).await;
    let csrf = session_csrf(addr, &cookie).await;
    let blocked = post_form(
        addr,
        &cookie,
        "/admin/moderation/block",
        &[
            ("csrf", &csrf),
            ("kind", "domain"),
            ("value", "spam.exemplo"),
            ("reason", ""),
        ],
    )
    .await;
    assert_eq!(blocked.status, 303, "{}", blocked.body);
    assert_eq!(
        store.queue_item("q1").unwrap().unwrap().status,
        QueueStatus::Dead
    );
    assert_eq!(
        store.queue_item("q2").unwrap().unwrap().status,
        QueueStatus::Pending
    );
    let page = request(addr, "GET", "/admin/moderation", Some(&cookie), None).await;
    assert!(page.body.contains("block_domain"), "{}", page.body);
}

#[tokio::test]
async fn remover_reacao_registra_motivo_no_diario() {
    let store = base_store();
    store.save_entry(&entry("e1", "nota")).unwrap();
    store
        .upsert_reaction(&reaction(
            "r1",
            "https://mastodon.exemplo/statuses/1",
            MARIA,
            "<p>ofensa gratuita</p>",
        ))
        .unwrap();
    let addr = serve(store.clone()).await;
    let cookie = login(addr).await;
    let csrf = session_csrf(addr, &cookie).await;
    let removed = post_form(
        addr,
        &cookie,
        "/admin/reactions/r1/delete",
        &[("csrf", &csrf), ("reason", "ofensa")],
    )
    .await;
    assert_eq!(removed.status, 303, "{}", removed.body);
    assert!(store
        .reaction_record_by_id("r1")
        .unwrap()
        .unwrap()
        .is_tombstoned());
    let log = store.moderation_log_recent(10).unwrap();
    let action = log
        .iter()
        .find(|a| a.action == "remove_reaction")
        .expect("remoção no diário");
    assert_eq!(action.reason.as_deref(), Some("ofensa"));
    assert_eq!(action.target, "https://mastodon.exemplo/statuses/1");
    let page = request(addr, "GET", "/admin/moderation", Some(&cookie), None).await;
    assert!(page.body.contains("remove_reaction"), "{}", page.body);
    assert!(page.body.contains("ofensa"), "{}", page.body);
}

#[tokio::test]
async fn silenciar_esconde_da_caixa_sem_apagar_e_dessilenciar_devolve() {
    let store = base_store();
    store.save_entry(&entry("e1", "nota")).unwrap();
    store
        .upsert_reaction(&reaction(
            "r1",
            "https://barulhento.exemplo/statuses/1",
            "https://barulhento.exemplo/users/eva",
            "<p>ruido sem fim</p>",
        ))
        .unwrap();
    let addr = serve(store.clone()).await;
    let cookie = login(addr).await;
    let csrf = session_csrf(addr, &cookie).await;
    let silenced = post_form(
        addr,
        &cookie,
        "/admin/moderation/silence",
        &[
            ("csrf", &csrf),
            ("value", "barulhento.exemplo"),
            ("reason", "ruído"),
        ],
    )
    .await;
    assert_eq!(silenced.status, 303, "{}", silenced.body);

    // Some da caixa da operadora e da página pública…
    let inbox = request(addr, "GET", "/admin/inbox/e1", Some(&cookie), None).await;
    assert!(!inbox.body.contains("ruido sem fim"), "{}", inbox.body);
    let public = request(addr, "GET", "/notes/nota", None, None).await;
    assert!(!public.body.contains("ruido sem fim"), "{}", public.body);
    // …mas continua viva no storage: silenciar não apaga.
    assert_eq!(store.reactions_for_entry("e1").unwrap().len(), 1);

    // Dessilenciar devolve a visão.
    let csrf = session_csrf(addr, &cookie).await;
    let back = post_form(
        addr,
        &cookie,
        "/admin/moderation/unsilence",
        &[("csrf", &csrf), ("value", "barulhento.exemplo")],
    )
    .await;
    assert_eq!(back.status, 303);
    let inbox = request(addr, "GET", "/admin/inbox/e1", Some(&cookie), None).await;
    assert!(inbox.body.contains("ruido sem fim"), "{}", inbox.body);
    let log = store.moderation_log_recent(10).unwrap();
    assert!(log.iter().any(|a| a.action == "silence_domain"));
    assert!(log.iter().any(|a| a.action == "unsilence_domain"));
}

fn pending_follower(store: &SqliteStore, actor: &str, inbox: &str, follow_id: &str) {
    store
        .upsert_follower(&ApFollower {
            actor_uri: actor.into(),
            inbox_url: inbox.into(),
            shared_inbox_url: None,
            state: "pending".into(),
            followed_at: NOW.into(),
            updated_at: NOW.into(),
        })
        .unwrap();
    let follow = serde_json::json!({
        "id": follow_id,
        "type": "Follow",
        "actor": actor,
        "object": "https://lumen.pink/ap/actor"
    });
    store
        .save_pending_follow(actor, &follow.to_string(), NOW)
        .unwrap();
}

#[tokio::test]
async fn seguidora_pendente_aprovada_gera_accept_e_rejeitada_gera_reject() {
    let store = base_store();
    pending_follower(
        &store,
        EVA,
        "https://pendente.exemplo/users/eva/inbox",
        "https://pendente.exemplo/follows/1",
    );
    pending_follower(
        &store,
        "https://pendente.exemplo/users/ivo",
        "https://pendente.exemplo/users/ivo/inbox",
        "https://pendente.exemplo/follows/2",
    );
    let addr = serve(store.clone()).await;
    let cookie = login(addr).await;

    // A página lista as duas pendentes.
    let page = request(addr, "GET", "/admin/moderation", Some(&cookie), None).await;
    assert!(page.body.contains(EVA), "{}", page.body);

    let csrf = session_csrf(addr, &cookie).await;
    let approved = post_form(
        addr,
        &cookie,
        "/admin/moderation/followers/approve",
        &[("csrf", &csrf), ("actor_uri", EVA)],
    )
    .await;
    assert_eq!(approved.status, 303, "{}", approved.body);
    let followers = store.followers(Some("accepted")).unwrap();
    assert_eq!(followers.len(), 1);
    assert_eq!(followers[0].actor_uri, EVA);
    assert!(store.pending_follow(EVA).unwrap().is_none());
    let queue = store.queue_recent(10).unwrap();
    let accept = queue
        .iter()
        .find(|item| {
            item.destination
                .starts_with("ap:https://pendente.exemplo/users/eva/inbox")
        })
        .expect("Accept enfileirado para a inbox dela");
    assert!(
        accept.payload_json.contains("\"Accept\""),
        "{}",
        accept.payload_json
    );
    assert!(
        accept
            .payload_json
            .contains("https://pendente.exemplo/follows/1"),
        "o Accept embute o Follow original: {}",
        accept.payload_json
    );

    let csrf = session_csrf(addr, &cookie).await;
    let rejected = post_form(
        addr,
        &cookie,
        "/admin/moderation/followers/reject",
        &[
            ("csrf", &csrf),
            ("actor_uri", "https://pendente.exemplo/users/ivo"),
            ("reason", "conta nova demais"),
        ],
    )
    .await;
    assert_eq!(rejected.status, 303, "{}", rejected.body);
    assert!(store
        .followers(None)
        .unwrap()
        .iter()
        .all(|f| f.actor_uri != "https://pendente.exemplo/users/ivo"));
    let queue = store.queue_recent(10).unwrap();
    let reject = queue
        .iter()
        .find(|item| {
            item.destination
                .starts_with("ap:https://pendente.exemplo/users/ivo/inbox")
        })
        .expect("Reject enfileirado");
    assert!(
        reject.payload_json.contains("\"Reject\""),
        "{}",
        reject.payload_json
    );

    let log = store.moderation_log_recent(10).unwrap();
    assert!(log.iter().any(|a| a.action == "approve_follower"));
    let reject_log = log
        .iter()
        .find(|a| a.action == "reject_follower")
        .expect("rejeição no diário");
    assert_eq!(reject_log.reason.as_deref(), Some("conta nova demais"));
}
