//! Descoberta e metadata IndieAuth (ticket #28, SPEC-012): um cliente
//! que conhece só a URL da operadora encontra o authorization endpoint
//! e o token endpoint pelo `Link` header ou pelas tags `<link>` da
//! home, e a metadata RFC 8414 declara exatamente as mesmas URLs.

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use trama_server::router;
use trama_storage_sqlite::{ActorProfile, SqliteStore};

const BASE: &str = "https://lumen.pink";

fn store_com_perfil() -> SqliteStore {
    let store = SqliteStore::open_in_memory().unwrap();
    store
        .save_actor_profile(&ActorProfile {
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
            updated_at: "2026-12-14T12:00:00Z".into(),
        })
        .unwrap();
    store
}

async fn serve(store: SqliteStore) -> std::net::SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, router(store)).await.unwrap();
    });
    addr
}

async fn get(addr: std::net::SocketAddr, path: &str) -> (u16, String) {
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    stream
        .write_all(format!("GET {path} HTTP/1.0\r\nHost: localhost\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).await.unwrap();
    let status: u16 = raw
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .unwrap_or(0);
    (status, raw)
}

/// Valor de um header da resposta crua (nome sem diferenciar caixa).
/// Se o header vier repetido em várias linhas, os valores são
/// juntados com vírgula, como o HTTP permite combinar.
fn header(raw: &str, name: &str) -> Option<String> {
    let headers = raw.split("\r\n\r\n").next().unwrap_or("");
    let values: Vec<&str> = headers
        .lines()
        .skip(1)
        .filter_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.trim().eq_ignore_ascii_case(name).then(|| value.trim())
        })
        .collect();
    (!values.is_empty()).then(|| values.join(", "))
}

fn body_json(raw: &str) -> serde_json::Value {
    let body = raw.split("\r\n\r\n").nth(1).unwrap_or("");
    serde_json::from_str(body).unwrap_or_else(|_| panic!("corpo não é JSON: {raw}"))
}

/// URL anunciada para um `rel` no Link header da home.
fn url_anunciada(link_header: &str, rel: &str) -> String {
    for part in link_header.split(',') {
        let part = part.trim();
        if part.contains(&format!("rel=\"{rel}\"")) {
            let url = part
                .trim_start_matches('<')
                .split('>')
                .next()
                .expect("link-value sem URL");
            return url.to_string();
        }
    }
    panic!("rel={rel} não anunciado em: {link_header}");
}

#[tokio::test]
async fn descoberta_pelo_link_header_da_home() {
    let addr = serve(store_com_perfil()).await;

    let (status, raw) = get(addr, "/").await;
    assert_eq!(status, 200);
    let link = header(&raw, "link").expect("home sem Link header");
    // O anúncio que já existia não pode sumir.
    assert!(
        link.contains(&format!("<{BASE}/webmention>; rel=\"webmention\"")),
        "{link}"
    );
    assert_eq!(
        url_anunciada(&link, "authorization_endpoint"),
        format!("{BASE}/auth/authorize")
    );
    assert_eq!(
        url_anunciada(&link, "token_endpoint"),
        format!("{BASE}/auth/token")
    );
}

#[tokio::test]
async fn descoberta_pelas_tags_html_da_home() {
    let addr = serve(store_com_perfil()).await;

    let (status, raw) = get(addr, "/").await;
    assert_eq!(status, 200);
    assert!(
        raw.contains(&format!(
            "<link rel=\"authorization_endpoint\" href=\"{BASE}/auth/authorize\">"
        )),
        "{raw}"
    );
    assert!(
        raw.contains(&format!(
            "<link rel=\"token_endpoint\" href=\"{BASE}/auth/token\">"
        )),
        "{raw}"
    );
}

#[tokio::test]
async fn metadata_rfc8414_coerente_com_o_anunciado() {
    let addr = serve(store_com_perfil()).await;

    let (_, home) = get(addr, "/").await;
    let link = header(&home, "link").expect("home sem Link header");

    let (status, raw) = get(addr, "/.well-known/oauth-authorization-server").await;
    assert_eq!(status, 200);
    let content_type = header(&raw, "content-type").unwrap_or_default();
    assert!(
        content_type.starts_with("application/json"),
        "{content_type}"
    );

    let metadata = body_json(&raw);
    assert_eq!(metadata["issuer"], BASE);
    // A metadata declara as MESMAS URLs que a home anuncia.
    assert_eq!(
        metadata["authorization_endpoint"],
        url_anunciada(&link, "authorization_endpoint")
    );
    assert_eq!(
        metadata["token_endpoint"],
        url_anunciada(&link, "token_endpoint")
    );
    assert_eq!(
        metadata["response_types_supported"],
        serde_json::json!(["code"])
    );
    assert_eq!(
        metadata["grant_types_supported"],
        serde_json::json!(["authorization_code"])
    );
    assert_eq!(
        metadata["code_challenge_methods_supported"],
        serde_json::json!(["S256"])
    );
    assert_eq!(
        metadata["token_endpoint_auth_methods_supported"],
        serde_json::json!(["none"])
    );
    // Vocabulário de escopos dos tokens do Trama (ADR-005).
    assert_eq!(
        metadata["scopes_supported"],
        serde_json::json!(["post:write", "media:upload", "reactions:read"])
    );
}

#[tokio::test]
async fn metadata_sem_perfil_configurado_e_503() {
    let addr = serve(SqliteStore::open_in_memory().unwrap()).await;

    let (status, _) = get(addr, "/.well-known/oauth-authorization-server").await;
    assert_eq!(status, 503);
}
