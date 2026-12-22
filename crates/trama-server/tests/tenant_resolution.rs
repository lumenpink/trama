//! Resolução de tenant pelo domínio (#52, SPEC-021, ADR-007): um
//! processo serve dois tenants de fixture e cada requisição é
//! atendida pelo tenant do `Host` que ela nomeia — posts, painéis,
//! atores, sessões, tokens e mídia não se misturam. Host fora do
//! mapa é 404 nomeado; `/healthz` é do processo e responde com
//! qualquer Host; o modo de um tenant só ignora o Host, como
//! sempre fez.

use std::io::Cursor;
use std::path::PathBuf;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use trama_core::{EntryType, InteractionContext, UniversalEntry, Visibility};
use trama_identity::SessionSigner;
use trama_media::MediaStore;
use trama_server::{
    router_with_fetcher, router_with_tenants, AdminState, GuardedFetcher, TenantRuntime,
};
use trama_storage_sqlite::{ActorProfile, SqliteStore};

const NOW: &str = "2026-12-15T12:00:00Z";
const ALFA: &str = "alfa.example";
const BETA: &str = "beta.example";
const SENHA_ALFA: &str = "senha-da-alfa-123";
const SENHA_BETA: &str = "senha-da-beta-456";

fn profile(handle: &str, domain: &str) -> ActorProfile {
    ActorProfile {
        handle: handle.into(),
        display_name: Some(format!("Casa de {handle}")),
        summary: None,
        avatar_url: None,
        base_url: format!("https://{domain}"),
        ap_actor_uri: Some(format!("https://{domain}/ap/actor")),
        ap_public_key_pem: Some(
            "-----BEGIN PUBLIC KEY-----\nfake\n-----END PUBLIC KEY-----\n".into(),
        ),
        ap_key_id: Some(format!("https://{domain}/ap/actor#main-key")),
        ap_key_algorithm: Some("rsa_sha256".into()),
        extensions: serde_json::json!({}),
        updated_at: NOW.into(),
    }
}

fn entry(domain: &str, slug: &str, body: &str) -> UniversalEntry {
    UniversalEntry {
        id: format!("id-{slug}"),
        slug: slug.into(),
        canonical_url: format!("https://{domain}/notes/{slug}"),
        entry_type: EntryType::Note,
        visibility: Visibility::Public,
        published_at: NOW.into(),
        updated_at: None,
        language: "pt-BR".into(),
        title: None,
        summary: None,
        body_markdown: body.into(),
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

fn tenant_store(handle: &str, domain: &str, password: &str) -> SqliteStore {
    let store = SqliteStore::open_in_memory().unwrap();
    store.save_actor_profile(&profile(handle, domain)).unwrap();
    trama_identity::set_initial_password(&store, password, NOW).unwrap();
    store
}

fn temp_dir(name: &str) -> PathBuf {
    // Único por chamada (#89): os testes desta suíte rodam em
    // paralelo no mesmo processo e dividiam nome+pid — a fixture
    // de um apagava o diretório que o outro estava usando.
    static CONTADOR: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = CONTADOR.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "trama-resolucao-{}-{}-{}",
        name,
        std::process::id(),
        n
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn jpeg_bytes(width: u32, height: u32) -> Vec<u8> {
    let img = image::DynamicImage::new_rgb8(width, height);
    let mut buf = Vec::new();
    img.write_to(&mut Cursor::new(&mut buf), image::ImageFormat::Jpeg)
        .unwrap();
    buf
}

/// Sobe o condomínio de fixture: alfa e beta no mesmo processo,
/// cada um com banco, senha, segredo de sessão e mídia próprios.
async fn serve_condominio() -> (std::net::SocketAddr, String) {
    let store_alfa = tenant_store("alfa", ALFA, SENHA_ALFA);
    store_alfa
        .save_entry(&entry(ALFA, "nota-da-alfa", "conteúdo só da alfa"))
        .unwrap();
    let store_beta = tenant_store("beta", BETA, SENHA_BETA);
    store_beta
        .save_entry(&entry(BETA, "nota-da-beta", "conteúdo só da beta"))
        .unwrap();

    // Mídia: um arquivo gravado na pasta da alfa, nenhum na beta.
    let media_alfa = MediaStore::new(temp_dir("alfa-media"));
    let stored = media_alfa.store(&jpeg_bytes(8, 4)).unwrap();
    let media_beta = MediaStore::new(temp_dir("beta-media"));

    let app = router_with_tenants(
        vec![
            TenantRuntime {
                domain: ALFA.into(),
                store: store_alfa,
                signer: None,
                admin: Some(AdminState::new(
                    SessionSigner::from_secret(vec![1u8; 32]).unwrap(),
                )),
                media: Some(media_alfa),
            },
            TenantRuntime {
                domain: BETA.into(),
                store: store_beta,
                signer: None,
                admin: Some(AdminState::new(
                    SessionSigner::from_secret(vec![2u8; 32]).unwrap(),
                )),
                media: Some(media_beta),
            },
        ],
        GuardedFetcher::new(),
        false,
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (addr, stored.file_name)
}

// ---- Cliente HTTP cru com Host escolhido -------------------------------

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
    fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.body)
            .unwrap_or_else(|_| panic!("corpo não é JSON: {}", self.body))
    }
}

async fn request(
    addr: std::net::SocketAddr,
    host: &str,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> HttpResult {
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let mut raw = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n");
    for (name, value) in headers {
        raw.push_str(&format!("{name}: {value}\r\n"));
    }
    if let Some(body) = body {
        raw.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    raw.push_str("\r\n");
    if let Some(body) = body {
        raw.push_str(body);
    }
    stream.write_all(raw.as_bytes()).await.unwrap();
    // Bytes, não String: a mídia servida é binária (JPEG) e o
    // cliente cru precisa atravessá-la sem exigir UTF-8.
    let mut bytes = Vec::new();
    stream.read_to_end(&mut bytes).await.unwrap();
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let (head, resp_body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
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

fn hidden_value(html: &str, name: &str) -> Option<String> {
    let marker = format!("name=\"{name}\" value=\"");
    let start = html.find(&marker)? + marker.len();
    let end = html[start..].find('"')? + start;
    Some(html[start..end].to_string())
}

/// Login completo num tenant (CSRF + senha) e devolve o cookie de
/// sessão pronto para o cabeçalho `Cookie`.
async fn login(addr: std::net::SocketAddr, host: &str, password: &str) -> String {
    let page = request(addr, host, "GET", "/admin/login", &[], None).await;
    assert_eq!(page.status, 200, "{}", page.body);
    let csrf = hidden_value(&page.body, "csrf").expect("csrf no formulário de login");
    let csrf_cookie = page.cookie("trama_csrf").expect("cookie csrf");
    let result = request(
        addr,
        host,
        "POST",
        "/admin/login",
        &[
            ("Cookie", &format!("trama_csrf={csrf_cookie}")),
            ("Content-Type", "application/x-www-form-urlencoded"),
        ],
        Some(&form_body(&[("password", password), ("csrf", &csrf)])),
    )
    .await;
    assert_eq!(result.status, 303, "{}", result.body);
    let session = result.cookie("trama_session").expect("cookie de sessão");
    format!("trama_session={session}")
}

#[tokio::test]
async fn dois_tenants_mesmo_processo_sem_mistura() {
    let (addr, media_file) = serve_condominio().await;

    // Home: cada domínio vê a própria casa e o próprio post.
    let home_alfa = request(addr, ALFA, "GET", "/", &[], None).await;
    assert_eq!(home_alfa.status, 200, "{}", home_alfa.body);
    assert!(
        home_alfa.body.contains("Casa de alfa"),
        "{}",
        home_alfa.body
    );
    assert!(home_alfa.body.contains("conteúdo só da alfa"));
    assert!(!home_alfa.body.contains("conteúdo só da beta"));
    let home_beta = request(addr, BETA, "GET", "/", &[], None).await;
    assert_eq!(home_beta.status, 200, "{}", home_beta.body);
    assert!(
        home_beta.body.contains("Casa de beta"),
        "{}",
        home_beta.body
    );
    assert!(!home_beta.body.contains("conteúdo só da alfa"));

    // Página canônica: a nota da alfa não existe no domínio da beta.
    let pagina = request(addr, ALFA, "GET", "/notes/nota-da-alfa", &[], None).await;
    assert_eq!(pagina.status, 200, "{}", pagina.body);
    let cruzada = request(addr, BETA, "GET", "/notes/nota-da-alfa", &[], None).await;
    assert_eq!(cruzada.status, 404, "{}", cruzada.body);

    // Feed: só as entradas do tenant resolvido.
    let feed = request(addr, BETA, "GET", "/feed.json", &[], None).await;
    assert_eq!(feed.status, 200);
    assert!(feed.body.contains("nota-da-beta"), "{}", feed.body);
    assert!(!feed.body.contains("nota-da-alfa"), "{}", feed.body);

    // Actor AP: o id mora no domínio resolvido.
    let actor = request(
        addr,
        ALFA,
        "GET",
        "/ap/actor",
        &[("Accept", "application/activity+json")],
        None,
    )
    .await;
    assert_eq!(actor.status, 200, "{}", actor.body);
    assert_eq!(actor.json()["id"], "https://alfa.example/ap/actor");
    let actor_beta = request(
        addr,
        BETA,
        "GET",
        "/ap/actor",
        &[("Accept", "application/activity+json")],
        None,
    )
    .await;
    assert_eq!(actor_beta.json()["id"], "https://beta.example/ap/actor");

    // WebFinger: o recurso da alfa resolve na alfa e não na beta.
    let wf = request(
        addr,
        ALFA,
        "GET",
        "/.well-known/webfinger?resource=acct%3Aalfa%40alfa.example",
        &[],
        None,
    )
    .await;
    assert_eq!(wf.status, 200, "{}", wf.body);
    assert_eq!(wf.json()["subject"], "acct:alfa@alfa.example");
    let wf_cruzado = request(
        addr,
        BETA,
        "GET",
        "/.well-known/webfinger?resource=acct%3Aalfa%40alfa.example",
        &[],
        None,
    )
    .await;
    assert_eq!(wf_cruzado.status, 404, "{}", wf_cruzado.body);

    // Metadata IndieAuth: o issuer é o do tenant resolvido.
    let meta_alfa = request(
        addr,
        ALFA,
        "GET",
        "/.well-known/oauth-authorization-server",
        &[],
        None,
    )
    .await;
    assert_eq!(meta_alfa.json()["issuer"], "https://alfa.example");
    let meta_beta = request(
        addr,
        BETA,
        "GET",
        "/.well-known/oauth-authorization-server",
        &[],
        None,
    )
    .await;
    assert_eq!(meta_beta.json()["issuer"], "https://beta.example");

    // Mídia: o arquivo da alfa é 404 no domínio da beta.
    let midia = request(
        addr,
        ALFA,
        "GET",
        &format!("/media/{media_file}"),
        &[],
        None,
    )
    .await;
    assert_eq!(midia.status, 200);
    let midia_cruzada = request(
        addr,
        BETA,
        "GET",
        &format!("/media/{media_file}"),
        &[],
        None,
    )
    .await;
    assert_eq!(midia_cruzada.status, 404);
}

#[tokio::test]
async fn host_desconhecido_e_404_nomeado_e_healthz_e_do_processo() {
    let (addr, _) = serve_condominio().await;

    let resposta = request(addr, "desconhecido.example", "GET", "/", &[], None).await;
    assert_eq!(resposta.status, 404, "{}", resposta.body);
    assert!(
        resposta.body.contains("desconhecido.example"),
        "o 404 precisa nomear o domínio pedido: {}",
        resposta.body
    );
    // E não vaza conteúdo de nenhum tenant.
    assert!(!resposta.body.contains("Casa de alfa"));
    assert!(!resposta.body.contains("Casa de beta"));

    // Host com porta e caixa alta resolve igual (normalização).
    let com_porta = request(addr, "ALFA.example:8443", "GET", "/", &[], None).await;
    assert_eq!(com_porta.status, 200, "{}", com_porta.body);
    assert!(com_porta.body.contains("Casa de alfa"));

    // /healthz é do processo: responde com qualquer Host.
    let health = request(addr, "desconhecido.example", "GET", "/healthz", &[], None).await;
    assert_eq!(health.status, 200);
    assert_eq!(health.body, "ok\n");
    let health_tenant = request(addr, ALFA, "GET", "/healthz", &[], None).await;
    assert_eq!(health_tenant.status, 200);
}

#[tokio::test]
async fn sessao_e_token_de_um_tenant_nao_valem_no_outro() {
    let (addr, _) = serve_condominio().await;

    // Sessão: login na alfa abre o painel da alfa…
    let cookie_alfa = login(addr, ALFA, SENHA_ALFA).await;
    let painel = request(
        addr,
        ALFA,
        "GET",
        "/admin",
        &[("Cookie", &cookie_alfa)],
        None,
    )
    .await;
    assert_eq!(painel.status, 200, "{}", painel.body);
    // …mas o mesmo cookie na beta volta para o login (assinatura é
    // do segredo da alfa; a sessão não atravessa).
    let cruzado = request(
        addr,
        BETA,
        "GET",
        "/admin",
        &[("Cookie", &cookie_alfa)],
        None,
    )
    .await;
    assert_eq!(cruzado.status, 303, "{}", cruzado.body);
    assert_eq!(cruzado.header("location"), Some("/admin/login"));
    // E a senha da alfa não abre a beta.
    let page = request(addr, BETA, "GET", "/admin/login", &[], None).await;
    let csrf = hidden_value(&page.body, "csrf").unwrap();
    let csrf_cookie = page.cookie("trama_csrf").unwrap();
    let negado = request(
        addr,
        BETA,
        "POST",
        "/admin/login",
        &[
            ("Cookie", &format!("trama_csrf={csrf_cookie}")),
            ("Content-Type", "application/x-www-form-urlencoded"),
        ],
        Some(&form_body(&[("password", SENHA_ALFA), ("csrf", &csrf)])),
    )
    .await;
    assert_eq!(negado.status, 401, "{}", negado.body);
}

#[tokio::test]
async fn micropub_cria_no_tenant_do_host_e_token_nao_cruza() {
    // Token emitido no banco da alfa, antes de o store entrar no
    // registro: o cofre consultado é o do tenant resolvido, então
    // o token precisa nascer no store que vai ser servido.
    let store_alfa = tenant_store("alfa", ALFA, SENHA_ALFA);
    let token = trama_identity::create_indieauth_token(
        &store_alfa,
        "https://cliente.exemplo/",
        vec!["post:write".to_string()],
        NOW,
    )
    .unwrap()
    .token;
    let store_beta = tenant_store("beta", BETA, SENHA_BETA);
    let app = router_with_tenants(
        vec![
            TenantRuntime {
                domain: ALFA.into(),
                store: store_alfa,
                signer: None,
                admin: None,
                media: None,
            },
            TenantRuntime {
                domain: BETA.into(),
                store: store_beta,
                signer: None,
                admin: None,
                media: None,
            },
        ],
        GuardedFetcher::new(),
        false,
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let bearer = format!("Bearer {token}");
    // O token da alfa na beta: 401, como se não existisse.
    let cruzado = request(
        addr,
        BETA,
        "POST",
        "/micropub",
        &[
            ("Authorization", &bearer),
            ("Content-Type", "application/x-www-form-urlencoded"),
        ],
        Some("h=entry&content=nota+invasora"),
    )
    .await;
    assert_eq!(cruzado.status, 401, "{}", cruzado.body);

    // Na alfa: 201 com Location no domínio da alfa.
    let criado = request(
        addr,
        ALFA,
        "POST",
        "/micropub",
        &[
            ("Authorization", &bearer),
            ("Content-Type", "application/x-www-form-urlencoded"),
        ],
        Some("h=entry&content=nota+criada+por+micropub"),
    )
    .await;
    assert_eq!(criado.status, 201, "{}", criado.body);
    let location = criado
        .header("location")
        .expect("Location da criação")
        .to_string();
    assert!(
        location.starts_with("https://alfa.example/notes/"),
        "Location devia ser canônica da alfa: {location}"
    );
    let path = location
        .strip_prefix("https://alfa.example")
        .unwrap()
        .to_string();
    let na_alfa = request(addr, ALFA, "GET", &path, &[], None).await;
    assert_eq!(na_alfa.status, 200, "{}", na_alfa.body);
    let na_beta = request(addr, BETA, "GET", &path, &[], None).await;
    assert_eq!(na_beta.status, 404, "{}", na_beta.body);
}

#[tokio::test]
async fn modo_um_tenant_so_ignora_o_host_como_sempre() {
    // O construtor de sempre: um tenant só, qualquer Host resolve
    // para ele — comportamento histórico, bit a bit.
    let store = tenant_store("alfa", ALFA, SENHA_ALFA);
    let app = router_with_fetcher(store, GuardedFetcher::new(), false);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let resposta = request(addr, "qualquer-coisa.example", "GET", "/", &[], None).await;
    assert_eq!(resposta.status, 200, "{}", resposta.body);
    assert!(resposta.body.contains("Casa de alfa"));
}
