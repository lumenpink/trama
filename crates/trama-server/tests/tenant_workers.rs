//! Laços de fundo iterando os tenants (#53, SPEC-022, ADR-007):
//! um ciclo do laço periódico processa as filas de **todos** os
//! tenants do condomínio, um de cada vez, reusando os
//! processadores e as filas que já vivem no banco de cada um.
//! Falha na fila de um tenant é registrada com o domínio dele e
//! não bloqueia a passagem dos demais; um tenant só processa
//! como o laço de sempre.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use axum::extract::State;
use axum::response::Html;
use axum::routing::{get, post};
use axum::Router;
use rsa::pkcs8::EncodePublicKey;
use rsa::{RsaPrivateKey, RsaPublicKey};
use trama_adapter_activitypub::entry_activity;
use trama_adapter_indieweb::JoajuRenderer;
use trama_core::{EntryType, InteractionContext, UniversalEntry, Visibility};
use trama_identity::ApSigner;
use trama_server::{
    ap_profile_of, enqueue_entry_delivery, enqueue_inbound, process_queues_cycle, ApOutcome,
    GuardedFetcher, Outcome, TenantQueues,
};
use trama_storage_sqlite::{ActorProfile, ApFollower, SqliteStore};

const NOW: &str = "2026-12-15T12:00:00Z";
const NOW_UNIX: i64 = 1_797_336_000;
const ALFA: &str = "alfa.example";
const BETA: &str = "beta.example";

// ---- Fixture: o "resto da web" dos dois tenants ----------------------------

/// Uma instância remota só para os dois tenants: serve a página
/// que menciona cada um e captura o que chega no inbox AP.
#[derive(Clone, Default)]
struct Remote {
    captured: Arc<Mutex<Vec<String>>>,
}

fn reply_html(target: &str, author: &str) -> String {
    format!(
        r#"<!DOCTYPE html><html><body><article class="h-entry">
        <a class="u-in-reply-to" href="{target}">post</a>
        <span class="p-author h-card"><a class="p-name u-url" href="https://maria.exemplo/">Maria</a></span>
        <div class="e-content"><p>Resposta para {author}.</p></div>
        </article></body></html>"#
    )
}

async fn remote_router(remote: Remote) -> SocketAddr {
    let app = Router::new()
        .route(
            "/alfa-source",
            get(|| async { Html(reply_html("https://alfa.example/notes/ola", "a alfa")) }),
        )
        .route(
            "/beta-source",
            get(|| async { Html(reply_html("https://beta.example/notes/ola", "a beta")) }),
        )
        .route(
            "/inbox",
            post(|State(remote): State<Remote>, body: String| async move {
                remote.captured.lock().unwrap().push(body);
                axum::http::StatusCode::ACCEPTED
            }),
        )
        .with_state(remote);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    addr
}

// ---- Chave da operadora da beta (gerada uma vez: RSA é lento) ---------------

fn operator_key() -> &'static (RsaPrivateKey, String) {
    static KEY: OnceLock<(RsaPrivateKey, String)> = OnceLock::new();
    KEY.get_or_init(|| {
        let private = RsaPrivateKey::new(&mut rand::rngs::OsRng, 2048).unwrap();
        let pem = RsaPublicKey::from(&private)
            .to_public_key_pem(rsa::pkcs8::LineEnding::LF)
            .unwrap();
        (private, pem)
    })
}

fn beta_signer() -> ApSigner {
    ApSigner::new(
        format!("https://{BETA}/ap/actor#main-key"),
        operator_key().0.clone(),
    )
    .unwrap()
}

// ---- Tenants de fixture ------------------------------------------------------

fn profile(handle: &str, domain: &str, public_pem: Option<String>) -> ActorProfile {
    ActorProfile {
        handle: handle.into(),
        display_name: Some(format!("Casa de {handle}")),
        summary: None,
        avatar_url: None,
        base_url: format!("https://{domain}"),
        ap_actor_uri: Some(format!("https://{domain}/ap/actor")),
        ap_public_key_pem: public_pem,
        ap_key_id: Some(format!("https://{domain}/ap/actor#main-key")),
        ap_key_algorithm: Some("rsa_sha256".into()),
        extensions: serde_json::json!({}),
        updated_at: NOW.into(),
    }
}

fn entry(domain: &str) -> UniversalEntry {
    UniversalEntry {
        id: format!("id-ola-{domain}"),
        slug: "ola".into(),
        canonical_url: format!("https://{domain}/notes/ola"),
        entry_type: EntryType::Note,
        visibility: Visibility::Public,
        published_at: NOW.into(),
        updated_at: None,
        language: "pt-BR".into(),
        title: None,
        summary: None,
        body_markdown: "Olá.".into(),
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

fn tenant_store(handle: &str, domain: &str, public_pem: Option<String>) -> SqliteStore {
    let store = SqliteStore::open_in_memory().unwrap();
    store
        .save_actor_profile(&profile(handle, domain, public_pem))
        .unwrap();
    store.save_entry(&entry(domain)).unwrap();
    store
}

/// A alfa com uma webmention de entrada vencida na fila.
fn alfa_com_mencao(addr: SocketAddr) -> SqliteStore {
    let store = tenant_store("alfa", ALFA, None);
    enqueue_inbound(
        &store,
        &format!("http://{addr}/alfa-source"),
        "https://alfa.example/notes/ola",
        NOW,
    )
    .unwrap();
    store
}

/// A beta com uma webmention de entrada **e** uma entrega
/// ActivityPub vencidas nas filas dela.
fn beta_com_mencao_e_entrega(addr: SocketAddr) -> SqliteStore {
    let store = tenant_store("beta", BETA, Some(operator_key().1.clone()));
    enqueue_inbound(
        &store,
        &format!("http://{addr}/beta-source"),
        "https://beta.example/notes/ola",
        NOW,
    )
    .unwrap();
    store
        .upsert_follower(&ApFollower {
            actor_uri: format!("http://{addr}/users/maria"),
            inbox_url: format!("http://{addr}/inbox"),
            shared_inbox_url: None,
            state: "accepted".to_string(),
            followed_at: NOW.to_string(),
            updated_at: NOW.to_string(),
        })
        .unwrap();
    let profile = ap_profile_of(&store).unwrap();
    let post = entry(BETA);
    let activity = entry_activity(&profile, &post, &JoajuRenderer)
        .unwrap()
        .unwrap();
    let ids = enqueue_entry_delivery(&store, &post, &activity, NOW).unwrap();
    assert_eq!(ids.len(), 1);
    store
}

fn queues(domain: &str, store: SqliteStore, signer: Option<ApSigner>) -> TenantQueues {
    TenantQueues {
        domain: domain.to_string(),
        store,
        signer,
    }
}

// ---- Testes ------------------------------------------------------------------

#[tokio::test]
async fn ciclo_processa_as_filas_dos_dois_tenants() {
    let remote = Remote::default();
    let addr = remote_router(remote.clone()).await;
    let fetcher = GuardedFetcher::for_tests([addr]);

    let alfa = alfa_com_mencao(addr);
    let beta = beta_com_mencao_e_entrega(addr);
    let tenants = vec![
        queues(ALFA, alfa.clone(), None),
        queues(BETA, beta.clone(), Some(beta_signer())),
    ];

    let results = process_queues_cycle(&tenants, &fetcher, NOW, NOW_UNIX).await;

    assert_eq!(results.len(), 2);
    let alfa_pass = results[0].as_ref().expect("passagem da alfa");
    assert_eq!(alfa_pass.domain, ALFA);
    assert_eq!(alfa_pass.webmention.len(), 1);
    assert_eq!(alfa_pass.webmention[0].1, Outcome::ReactionStored);
    assert!(alfa_pass.activitypub.is_empty(), "alfa não tem assinador");

    let beta_pass = results[1].as_ref().expect("passagem da beta");
    assert_eq!(beta_pass.domain, BETA);
    assert_eq!(beta_pass.webmention.len(), 1);
    assert_eq!(beta_pass.webmention[0].1, Outcome::ReactionStored);
    assert_eq!(beta_pass.activitypub.len(), 1);
    assert_eq!(beta_pass.activitypub[0].1, ApOutcome::Delivered);

    // A entrega AP da beta chegou mesmo ao inbox remoto.
    let captured = remote.captured.lock().unwrap();
    assert_eq!(captured.len(), 1);
    let create: serde_json::Value = serde_json::from_str(&captured[0]).unwrap();
    assert_eq!(create["type"], "Create");
    assert_eq!(create["object"]["id"], "https://beta.example/notes/ola");
    drop(captured);

    // Cada reação caiu no banco do próprio tenant — nada cruzou.
    assert_eq!(
        alfa.reactions_for_entry("id-ola-alfa.example")
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        beta.reactions_for_entry("id-ola-beta.example")
            .unwrap()
            .len(),
        1
    );
    assert!(alfa
        .reactions_for_entry("id-ola-beta.example")
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn falha_num_tenant_registra_o_dominio_e_nao_bloqueia_o_outro() {
    let remote = Remote::default();
    let addr = remote_router(remote).await;
    let fetcher = GuardedFetcher::for_tests([addr]);

    // A alfa é um tenant de arquivo cuja fila é sabotada depois da
    // partida: a tabela some por uma segunda conexão, como um
    // banco corrompido faria.
    let dir = temp_dir("alfa-quebrada");
    let db_path = dir.join("trama.db");
    let alfa = SqliteStore::open(&db_path).unwrap();
    alfa.save_actor_profile(&profile("alfa", ALFA, None))
        .unwrap();
    alfa.save_entry(&entry(ALFA)).unwrap();
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch("DROP TABLE federation_queue").unwrap();
    }

    let beta = tenant_store("beta", BETA, None);
    enqueue_inbound(
        &beta,
        &format!("http://{addr}/beta-source"),
        "https://beta.example/notes/ola",
        NOW,
    )
    .unwrap();

    // A quebrada vem **primeiro**: a iteração precisa passar por
    // ela e ainda assim processar a beta no mesmo ciclo.
    let tenants = vec![queues(ALFA, alfa, None), queues(BETA, beta.clone(), None)];
    let results = process_queues_cycle(&tenants, &fetcher, NOW, NOW_UNIX).await;

    assert_eq!(results.len(), 2);
    let failure = results[0].as_ref().expect_err("a alfa tinha de falhar");
    assert_eq!(failure.domain, ALFA);
    assert!(
        failure.error.contains("federation_queue"),
        "o motivo nomeia a fila: {}",
        failure.error
    );

    let beta_pass = results[1].as_ref().expect("a beta processa mesmo assim");
    assert_eq!(beta_pass.domain, BETA);
    assert_eq!(beta_pass.webmention.len(), 1);
    assert_eq!(beta_pass.webmention[0].1, Outcome::ReactionStored);
    assert_eq!(
        beta.reactions_for_entry("id-ola-beta.example")
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn ciclo_de_um_tenant_so_processa_como_o_laco_de_sempre() {
    let remote = Remote::default();
    let addr = remote_router(remote).await;
    let fetcher = GuardedFetcher::for_tests([addr]);

    let alfa = alfa_com_mencao(addr);
    let tenants = vec![queues(ALFA, alfa.clone(), None)];

    let results = process_queues_cycle(&tenants, &fetcher, NOW, NOW_UNIX).await;
    assert_eq!(results.len(), 1);
    let pass = results[0].as_ref().expect("passagem da alfa");
    assert_eq!(pass.webmention.len(), 1);
    assert_eq!(pass.webmention[0].1, Outcome::ReactionStored);

    // Segundo ciclo: a fila já drenou, nada reprocessa.
    let results = process_queues_cycle(&tenants, &fetcher, NOW, NOW_UNIX).await;
    let pass = results[0].as_ref().expect("segunda passagem da alfa");
    assert!(pass.webmention.is_empty());
    assert!(pass.activitypub.is_empty());
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("trama-workers-{}-{}", name, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}
