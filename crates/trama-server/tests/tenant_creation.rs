//! Criação de tenant pela identidade e adoção do layout
//! (ticket #54, SPEC-023, ADR-007): a ponta servida do aceite.
//!
//! Duas provas:
//!
//! 1. Tenants criados por `trama_identity::create_tenant` — a
//!    mesma função que a CLI `tenant-create` chama — são
//!    descobertos na raiz e servidos pelo processo com **h-card
//!    e ator próprios**: handle, nome e chave de cada domínio,
//!    sem mistura.
//! 2. O mecanismo de adoção do layout: uma “instalação antiga”
//!    (banco, mídia e segredos numa pasta plana, como a
//!    instância de um domínio só de hoje) é **movida** para
//!    `tenants/<domínio>/` com um `tenant.toml` escrito à mão, e
//!    a descoberta a serve com perfil, senha e mídia intactos —
//!    mover, não converter. A execução em produção é processo
//!    da Lumen; aqui é fixture, sem tocar em produção.

use std::path::PathBuf;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use trama_identity::{create_tenant, SessionSigner, TenantCreate};
use trama_server::tenant::discover_tenants;
use trama_server::{router_with_tenants, AdminState, GuardedFetcher, TenantRuntime};
use trama_storage_sqlite::{ActorProfile, SqliteStore};

const NOW: &str = "2026-12-15T12:00:00Z";
const ALFA: &str = "alfa.example";
const BETA: &str = "beta.example";

fn temp_root(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "trama-tenant-creation-{}-{}",
        name,
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

// ---- Cliente HTTP cru com Host escolhido (o mesmo padrão dos
// testes de resolução: a resolução é pelo Host de verdade) ----

struct HttpResult {
    status: u16,
    body: String,
}

impl HttpResult {
    fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.body)
            .unwrap_or_else(|_| panic!("corpo não é JSON: {}", self.body))
    }
}

async fn get(addr: std::net::SocketAddr, host: &str, path: &str) -> HttpResult {
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let raw = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nAccept: application/activity+json\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(raw.as_bytes()).await.unwrap();
    let mut text = String::new();
    stream.read_to_string(&mut text).await.unwrap();
    let status = text
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .unwrap_or(0);
    let body = text
        .split_once("\r\n\r\n")
        .map(|(_, body)| body.to_string())
        .unwrap_or_default();
    // Corpo pode vir em chunked; os testes de resolução lidam com
    // isso decodificando — aqui as respostas pedidas são curtas
    // e o servidor responde com Content-Length nestas rotas.
    HttpResult { status, body }
}

/// Sobe o condomínio a partir da raiz, como o `serve_tenants`
/// do binário: um runtime por tenant descoberto, com os
/// componentes da pasta de cada um.
async fn serve_root(root: &std::path::Path) -> std::net::SocketAddr {
    let tenants = discover_tenants(root).unwrap();
    let mut runtimes = Vec::new();
    for tenant in &tenants {
        let session = SessionSigner::load_or_create(&tenant.secrets_dir()).unwrap();
        runtimes.push(TenantRuntime {
            domain: tenant.domain().to_string(),
            store: tenant.open_store().unwrap(),
            signer: None,
            admin: Some(AdminState::new(session)),
            media: Some(tenant.media_store()),
        });
    }
    let app = router_with_tenants(runtimes, GuardedFetcher::new(), false);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    addr
}

#[tokio::test]
async fn tenant_criado_e_servido_com_hcard_e_ator_proprios() {
    let root = temp_root("servido");
    let alfa = create_tenant(
        &root,
        ALFA,
        &TenantCreate {
            handle: "alfa".to_string(),
            display_name: Some("Casa da Alfa".to_string()),
        },
        Some("senha-da-alfa-123"),
        NOW,
    )
    .unwrap();
    assert_eq!(alfa.domain, ALFA);
    create_tenant(
        &root,
        BETA,
        &TenantCreate {
            handle: "beta".to_string(),
            display_name: Some("Casa da Beta".to_string()),
        },
        Some("senha-da-beta-456"),
        NOW,
    )
    .unwrap();

    // A descoberta encontra os dois, válidos, na mesma raiz.
    let tenants = discover_tenants(&root).unwrap();
    assert_eq!(tenants.len(), 2);

    let addr = serve_root(&root).await;

    // h-card: cada domínio apresenta a própria casa.
    let home_alfa = get(addr, ALFA, "/").await;
    assert_eq!(home_alfa.status, 200, "{}", home_alfa.body);
    assert!(home_alfa.body.contains("h-card"), "{}", home_alfa.body);
    assert!(
        home_alfa.body.contains("Casa da Alfa"),
        "{}",
        home_alfa.body
    );
    assert!(
        !home_alfa.body.contains("Casa da Beta"),
        "{}",
        home_alfa.body
    );
    let home_beta = get(addr, BETA, "/").await;
    assert_eq!(home_beta.status, 200, "{}", home_beta.body);
    assert!(
        home_beta.body.contains("Casa da Beta"),
        "{}",
        home_beta.body
    );
    assert!(
        !home_beta.body.contains("Casa da Alfa"),
        "{}",
        home_beta.body
    );

    // Ator: id, handle e chave são os do tenant — e as chaves
    // dos dois são pares diferentes.
    let store_alfa = SqliteStore::open(root.join(ALFA).join("trama.db")).unwrap();
    let profile_alfa = store_alfa.actor_profile().unwrap().unwrap();
    let actor_alfa = get(addr, ALFA, "/ap/actor").await;
    assert_eq!(actor_alfa.status, 200, "{}", actor_alfa.body);
    let doc = actor_alfa.json();
    assert_eq!(doc["id"], "https://alfa.example/ap/actor");
    assert_eq!(doc["preferredUsername"], "alfa");
    assert_eq!(
        doc["publicKey"]["publicKeyPem"],
        profile_alfa.ap_public_key_pem.as_deref().unwrap()
    );
    let actor_beta = get(addr, BETA, "/ap/actor").await;
    let doc_beta = actor_beta.json();
    assert_eq!(doc_beta["id"], "https://beta.example/ap/actor");
    assert_eq!(doc_beta["preferredUsername"], "beta");
    assert_ne!(
        doc_beta["publicKey"]["publicKeyPem"], doc["publicKey"]["publicKeyPem"],
        "cada tenant tem o próprio par de chaves"
    );
}

#[test]
fn adocao_do_layout_preserva_a_instancia_existente() {
    // A “instalação antiga”: pasta plana com banco, mídia e
    // segredos, como a instância de um domínio só opera hoje.
    let base = temp_root("adocao");
    let legacy = base.join("instalacao-antiga");
    let secrets = legacy.join("secrets");
    std::fs::create_dir_all(legacy.join("media")).unwrap();
    std::fs::create_dir_all(&secrets).unwrap();
    let store = SqliteStore::open(legacy.join("trama.db")).unwrap();
    store
        .save_actor_profile(&ActorProfile {
            handle: "lumen".into(),
            display_name: Some("Lumen".into()),
            summary: None,
            avatar_url: None,
            base_url: "https://legado.example".into(),
            ap_actor_uri: Some("https://legado.example/ap/actor".into()),
            ap_public_key_pem: Some(
                "-----BEGIN PUBLIC KEY-----\nfake\n-----END PUBLIC KEY-----\n".into(),
            ),
            ap_key_id: Some("https://legado.example/ap/actor#main-key".into()),
            ap_key_algorithm: Some("rsa_sha256".into()),
            extensions: serde_json::json!({}),
            updated_at: NOW.into(),
        })
        .unwrap();
    trama_identity::set_initial_password(&store, "senha-da-lumen-123", NOW).unwrap();
    drop(store);
    SessionSigner::load_or_create(&secrets).unwrap();
    std::fs::write(legacy.join("media/foto.jpg"), b"bytes-da-foto").unwrap();

    // A adoção, como o OPERACAO documenta: criar a pasta do
    // domínio na raiz, mover os três itens para dentro dela e
    // escrever o tenant.toml com o handle e a trava.
    let root = base.join("tenants");
    let dir = root.join("legado.example");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::rename(legacy.join("trama.db"), dir.join("trama.db")).unwrap();
    std::fs::rename(legacy.join("media"), dir.join("media")).unwrap();
    std::fs::rename(legacy.join("secrets"), dir.join("secrets")).unwrap();
    std::fs::write(
        dir.join("tenant.toml"),
        "handle = \"lumen\"\ndomain = \"legado.example\"\n",
    )
    .unwrap();

    // A descoberta valida e serve o tenant adotado, intacto.
    let tenants = discover_tenants(&root).unwrap();
    assert_eq!(tenants.len(), 1);
    let tenant = &tenants[0];
    assert_eq!(tenant.domain(), "legado.example");
    assert_eq!(tenant.config().handle, "lumen");
    let store = tenant.open_store().unwrap();
    let profile = store.actor_profile().unwrap().unwrap();
    assert_eq!(profile.handle, "lumen");
    assert_eq!(profile.base_url, "https://legado.example");
    assert!(
        trama_identity::verify_password(&store, "senha-da-lumen-123").unwrap(),
        "a senha da instância adotada precisa continuar valendo"
    );
    assert_eq!(
        std::fs::read(tenant.media_dir().join("foto.jpg")).unwrap(),
        b"bytes-da-foto",
        "a mídia muda de endereço junto, sem conversão"
    );
}
