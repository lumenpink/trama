//! Webmention ponta a ponta sem rede externa (ticket #7): servidor de
//! fixture local como "site da Maria", allowlist exata dele no fetcher de
//! teste — e o fetcher de produção provando que barraria o mesmo endereço.

use std::collections::HashMap;
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Redirect};
use axum::routing::{get, post};
use axum::Router;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use trama_core::{EntryType, InteractionContext, ReactionType, UniversalEntry, Visibility};
use trama_server::{
    enqueue_inbound, enqueue_outbound, process_due, router_with_fetcher, DnsResolver, FetchError,
    GuardedFetcher, Outcome,
};
use trama_storage_sqlite::{ActorProfile, SqliteStore};

const TARGET: &str = "https://lumen.pink/notes/ola";
const NOW: &str = "2027-01-01T00:00:00Z";
const NOW_UNIX: i64 = 1_798_761_600;

#[derive(Clone, Default)]
struct Fixture {
    source_html: Arc<Mutex<String>>,
    received: Arc<Mutex<Vec<String>>>,
    fail_next_post: Arc<AtomicBool>,
    hits: Arc<AtomicUsize>,
}

fn reply_html() -> String {
    format!(
        r#"<!DOCTYPE html><html><body><article class="h-entry">
        <a class="u-in-reply-to" href="{TARGET}">post</a>
        <span class="p-author h-card"><a class="p-name u-url" href="https://maria.exemplo/">Maria</a></span>
        <div class="e-content"><p>Resposta da Maria.</p></div>
        </article></body></html>"#
    )
}

async fn fixture_router(fixture: Fixture) -> SocketAddr {
    let app = Router::new()
        .route(
            "/source",
            get(|State(f): State<Fixture>| async move {
                f.hits.fetch_add(1, Ordering::SeqCst);
                Html(f.source_html.lock().unwrap().clone())
            }),
        )
        .route(
            "/like",
            get(|| async {
                Html(format!(
                    r#"<article class="h-entry"><a class="u-like-of" href="{TARGET}">curtiu</a></article>"#
                ))
            }),
        )
        .route(
            "/redirect-private",
            get(|| async { Redirect::temporary("http://127.0.0.1:9/admin") }),
        )
        .route(
            "/redirect-source",
            get(|| async { Redirect::temporary("/source") }),
        )
        .route(
            "/big",
            get(|| async { Html(format!("<p>{}</p>", "x".repeat(600 * 1024))) }),
        )
        .route("/gone", get(|| async { StatusCode::GONE }))
        .route(
            "/plain",
            get(|| async { ([(header::CONTENT_TYPE, "text/plain")], "só texto") }),
        )
        .route(
            "/target-page",
            get(|| async {
                Html(r#"<html><head><link rel="webmention" href="/wm-endpoint"></head>
                        <body>post alvo</body></html>"#)
            }),
        )
        .route(
            "/target-header",
            get(|| async {
                (
                    [(header::LINK, "</wm-endpoint>; rel=\"webmention\"")],
                    Html("<html><body>sem link no html</body></html>"),
                )
                    .into_response()
            }),
        )
        .route("/target-sem-endpoint", get(|| async { Html("<p>nada</p>") }))
        .route(
            "/wm-endpoint",
            post(|State(f): State<Fixture>, body: String| async move {
                f.received.lock().unwrap().push(body);
                if f.fail_next_post.swap(false, Ordering::SeqCst) {
                    StatusCode::INTERNAL_SERVER_ERROR
                } else {
                    StatusCode::ACCEPTED
                }
            }),
        )
        .route(
            "/echo-host",
            get(|headers: HeaderMap| async move {
                headers
                    .get(header::HOST)
                    .and_then(|value| value.to_str().ok())
                    .unwrap_or_default()
                    .to_string()
            }),
        )
        .with_state(fixture);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    addr
}

fn entry(slug: &str, visibility: Visibility) -> UniversalEntry {
    UniversalEntry {
        id: format!("id-{slug}"),
        slug: slug.into(),
        canonical_url: format!("https://lumen.pink/notes/{slug}"),
        entry_type: EntryType::Note,
        visibility,
        published_at: "2026-12-13T12:00:00Z".into(),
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

fn store_com_post() -> SqliteStore {
    let store = SqliteStore::open_in_memory().unwrap();
    store
        .save_actor_profile(&ActorProfile {
            handle: "lumen".into(),
            display_name: Some("Lumen".into()),
            summary: None,
            avatar_url: None,
            base_url: "https://lumen.pink".into(),
            ap_actor_uri: None,
            ap_public_key_pem: None,
            ap_key_id: None,
            ap_key_algorithm: None,
            extensions: serde_json::json!({}),
            updated_at: "2026-12-13T12:00:00Z".into(),
        })
        .unwrap();
    store.save_entry(&entry("ola", Visibility::Public)).unwrap();
    store
        .save_entry(&entry("segredo", Visibility::Private))
        .unwrap();
    store
}

async fn process(store: &SqliteStore, fetcher: &GuardedFetcher) -> Vec<(String, Outcome)> {
    process_due(store, fetcher, NOW, NOW_UNIX, "teste").await
}

#[tokio::test]
async fn mencao_valida_vira_reacao_e_reverificacao_preserva_id() {
    let fixture = Fixture::default();
    *fixture.source_html.lock().unwrap() = reply_html();
    let addr = fixture_router(fixture.clone()).await;
    let store = store_com_post();
    let fetcher = GuardedFetcher::for_tests([addr]);
    let source = format!("http://{addr}/source");

    enqueue_inbound(&store, &source, TARGET, NOW).unwrap();
    let outcomes = process(&store, &fetcher).await;
    assert_eq!(outcomes[0].1, Outcome::ReactionStored);

    let reactions = store.reactions_for_entry("id-ola").unwrap();
    assert_eq!(reactions.len(), 1);
    assert_eq!(reactions[0].reaction_type, ReactionType::Reply);
    assert_eq!(reactions[0].actor.name.as_deref(), Some("Maria"));
    assert!(reactions[0]
        .content_html
        .as_deref()
        .unwrap()
        .contains("Resposta da Maria"));
    let primeiro_id = reactions[0].id.clone();

    // Edição na source + re-verificação: mesmo id, conteúdo novo, sem duplicar.
    *fixture.source_html.lock().unwrap() =
        reply_html().replace("Resposta da Maria.", "Resposta editada.");
    enqueue_inbound(&store, &source, TARGET, NOW).unwrap();
    process(&store, &fetcher).await;
    let reactions = store.reactions_for_entry("id-ola").unwrap();
    assert_eq!(reactions.len(), 1);
    assert_eq!(reactions[0].id, primeiro_id);
    assert!(reactions[0]
        .content_html
        .as_deref()
        .unwrap()
        .contains("editada"));
}

#[tokio::test]
async fn like_detectado_e_redirect_relativo_seguido() {
    let fixture = Fixture::default();
    *fixture.source_html.lock().unwrap() = reply_html();
    let addr = fixture_router(fixture).await;
    let store = store_com_post();
    let fetcher = GuardedFetcher::for_tests([addr]);

    enqueue_inbound(&store, &format!("http://{addr}/like"), TARGET, NOW).unwrap();
    enqueue_inbound(
        &store,
        &format!("http://{addr}/redirect-source"),
        TARGET,
        NOW,
    )
    .unwrap();
    process(&store, &fetcher).await;

    let reactions = store.reactions_for_entry("id-ola").unwrap();
    assert_eq!(reactions.len(), 2);
    assert!(reactions
        .iter()
        .any(|reaction| reaction.reaction_type == ReactionType::Like));
    assert!(reactions
        .iter()
        .any(|reaction| reaction.reaction_type == ReactionType::Reply));
}

#[tokio::test]
async fn remocao_do_link_e_410_geram_tombstone() {
    let fixture = Fixture::default();
    *fixture.source_html.lock().unwrap() = reply_html();
    let addr = fixture_router(fixture.clone()).await;
    let store = store_com_post();
    let fetcher = GuardedFetcher::for_tests([addr]);
    let source = format!("http://{addr}/source");

    enqueue_inbound(&store, &source, TARGET, NOW).unwrap();
    process(&store, &fetcher).await;
    assert_eq!(store.reactions_for_entry("id-ola").unwrap().len(), 1);

    // Link removido da source: re-verificação apaga a reação.
    *fixture.source_html.lock().unwrap() = "<html><body>apaguei</body></html>".to_string();
    enqueue_inbound(&store, &source, TARGET, NOW).unwrap();
    let outcomes = process(&store, &fetcher).await;
    assert_eq!(outcomes[0].1, Outcome::ReactionRemoved);
    assert!(store.reactions_for_entry("id-ola").unwrap().is_empty());

    // Tombstone respeitado: link de volta não ressuscita (decisão do #4).
    *fixture.source_html.lock().unwrap() = reply_html();
    enqueue_inbound(&store, &source, TARGET, NOW).unwrap();
    process(&store, &fetcher).await;
    assert!(store.reactions_for_entry("id-ola").unwrap().is_empty());

    // 410 Gone em source nova também não cria reação.
    enqueue_inbound(&store, &format!("http://{addr}/gone"), TARGET, NOW).unwrap();
    let outcomes = process(&store, &fetcher).await;
    assert_eq!(outcomes[0].1, Outcome::ReactionRemoved);
}

#[tokio::test]
async fn ssrf_producao_bloqueia_loopback_sem_conectar() {
    let fixture = Fixture::default();
    *fixture.source_html.lock().unwrap() = reply_html();
    let addr = fixture_router(fixture.clone()).await;
    let store = store_com_post();
    // Fetcher de PRODUÇÃO: sem allowlist nenhuma.
    let fetcher = GuardedFetcher::new();

    enqueue_inbound(&store, &format!("http://{addr}/source"), TARGET, NOW).unwrap();
    let outcomes = process(&store, &fetcher).await;
    assert!(
        matches!(&outcomes[0].1, Outcome::Dead(erro) if erro.contains("anti-SSRF")),
        "{outcomes:?}"
    );
    // Nem conectou: o fixture não viu requisição nenhuma.
    assert_eq!(fixture.hits.load(Ordering::SeqCst), 0);
    assert!(store.reactions_for_entry("id-ola").unwrap().is_empty());
}

#[tokio::test]
async fn redirect_para_privado_e_corpo_gigante_e_content_type_errado() {
    let fixture = Fixture::default();
    let addr = fixture_router(fixture).await;
    let store = store_com_post();
    let fetcher = GuardedFetcher::for_tests([addr]);

    // Redirect da fixture (permitida) para 127.0.0.1:9 (não permitida).
    enqueue_inbound(
        &store,
        &format!("http://{addr}/redirect-private"),
        TARGET,
        NOW,
    )
    .unwrap();
    let outcomes = process(&store, &fetcher).await;
    assert!(
        matches!(&outcomes[0].1, Outcome::Dead(erro) if erro.contains("anti-SSRF")),
        "{outcomes:?}"
    );

    enqueue_inbound(&store, &format!("http://{addr}/big"), TARGET, NOW).unwrap();
    let outcomes = process(&store, &fetcher).await;
    assert!(
        matches!(&outcomes[0].1, Outcome::Dead(erro) if erro.contains("teto")),
        "{outcomes:?}"
    );

    enqueue_inbound(&store, &format!("http://{addr}/plain"), TARGET, NOW).unwrap();
    let outcomes = process(&store, &fetcher).await;
    assert!(
        matches!(&outcomes[0].1, Outcome::Dead(erro) if erro.contains("content-type")),
        "{outcomes:?}"
    );
    assert!(store.reactions_for_entry("id-ola").unwrap().is_empty());
}

#[tokio::test]
async fn dominio_bloqueado_e_auto_eco_nao_entram() {
    let fixture = Fixture::default();
    *fixture.source_html.lock().unwrap() = reply_html();
    let addr = fixture_router(fixture).await;
    let store = store_com_post();
    let fetcher = GuardedFetcher::for_tests([addr]);

    store
        .block("domain", "127.0.0.1", Some("teste"), NOW)
        .unwrap();
    enqueue_inbound(&store, &format!("http://{addr}/source"), TARGET, NOW).unwrap();
    let outcomes = process(&store, &fetcher).await;
    assert_eq!(outcomes[0].1, Outcome::ReactionRemoved);
    assert!(store.reactions_for_entry("id-ola").unwrap().is_empty());

    // Menção da própria casa: nem busca.
    enqueue_inbound(&store, "https://lumen.pink/notes/outra", TARGET, NOW).unwrap();
    let outcomes = process(&store, &fetcher).await;
    assert_eq!(outcomes[0].1, Outcome::ReactionRemoved);
}

#[tokio::test]
async fn saida_descobre_envia_e_tenta_de_novo_na_fila() {
    let fixture = Fixture::default();
    fixture.fail_next_post.store(true, Ordering::SeqCst);
    let addr = fixture_router(fixture.clone()).await;
    let store = store_com_post();
    let fetcher = GuardedFetcher::for_tests([addr]);

    let mut post = entry("resposta", Visibility::Public);
    post.entry_type = EntryType::Reply;
    post.interaction.in_reply_to = vec![format!("http://{addr}/target-page")];
    store.save_entry(&post).unwrap();

    let ids = enqueue_outbound(&store, &post, NOW).unwrap();
    assert_eq!(ids.len(), 1);

    // Primeira tentativa: endpoint responde 500, volta para a fila.
    let outcomes = process(&store, &fetcher).await;
    assert!(
        matches!(outcomes[0].1, Outcome::RetryScheduled(_)),
        "{outcomes:?}"
    );
    let item = store.queue_item(&ids[0]).unwrap().unwrap();
    assert_eq!(item.attempts, 1);
    assert!(item.next_retry_at.as_str() > NOW);

    // Antes do backoff vencer, não tenta.
    assert!(process(&store, &fetcher).await.is_empty());

    // Depois do backoff, entrega.
    let depois = "2027-01-01T00:02:00Z";
    let outcomes = process_due(&store, &fetcher, depois, NOW_UNIX + 120, "teste").await;
    assert_eq!(outcomes[0].1, Outcome::Sent);
    let received = fixture.received.lock().unwrap();
    assert_eq!(received.len(), 2);
    let form: HashMap<String, String> = received[1]
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect();
    assert!(
        form["source"].contains("lumen.pink%2Fnotes%2Fresposta"),
        "{form:?}"
    );
    assert!(form["target"].contains("target-page"), "{form:?}");
}

#[tokio::test]
async fn saida_por_cabecalho_link_e_sem_endpoint() {
    let fixture = Fixture::default();
    let addr = fixture_router(fixture.clone()).await;
    let store = store_com_post();
    let fetcher = GuardedFetcher::for_tests([addr]);

    let mut post = entry("resposta", Visibility::Public);
    post.body_markdown = format!(
        "cito [um](http://{addr}/target-header) e [outro](http://{addr}/target-sem-endpoint)"
    );
    store.save_entry(&post).unwrap();
    enqueue_outbound(&store, &post, NOW).unwrap();
    let outcomes = process(&store, &fetcher).await;
    assert_eq!(outcomes.len(), 2);
    assert!(outcomes
        .iter()
        .any(|(_, outcome)| *outcome == Outcome::Sent));
    assert!(outcomes
        .iter()
        .any(|(_, outcome)| *outcome == Outcome::NoEndpoint));
    assert_eq!(fixture.received.lock().unwrap().len(), 1);

    // Entrada privada não envia nada.
    let privada = entry("segredo", Visibility::Private);
    assert!(enqueue_outbound(&store, &privada, NOW).unwrap().is_empty());
}

struct ResolverFixo(IpAddr);

impl DnsResolver for ResolverFixo {
    fn resolve<'a>(
        &'a self,
        _host: &'a str,
        _port: u16,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<IpAddr>, FetchError>> + Send + 'a>> {
        let ip = self.0;
        Box::pin(async move { Ok(vec![ip]) })
    }
}

#[tokio::test]
async fn conexao_pinada_no_ip_validado_com_host_original() {
    let fixture = Fixture::default();
    let addr = fixture_router(fixture).await;
    // maria.exemplo "resolve" para a fixture; o Host que chega lá tem que
    // ser o nome original, provando pinning sem trocar a identidade.
    let fetcher =
        GuardedFetcher::with_resolver(Arc::new(ResolverFixo("127.0.0.1".parse().unwrap())), [addr]);
    let response = fetcher
        .get(&url::Url::parse(&format!("http://maria.exemplo:{}/echo-host", addr.port())).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status, 200);
    assert_eq!(
        response.body_text(),
        format!("maria.exemplo:{}", addr.port())
    );
}

async fn http(addr: SocketAddr, request: &str) -> (u16, String) {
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

#[tokio::test]
async fn endpoint_202_estado_rejeicoes_e_anuncio() {
    let fixture = Fixture::default();
    *fixture.source_html.lock().unwrap() = reply_html();
    let fixture_addr = fixture_router(fixture).await;
    let store = store_com_post();
    let fetcher = GuardedFetcher::for_tests([fixture_addr]);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = router_with_fetcher(store, fetcher, false);
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let post = |body: String| async move {
        let request = format!(
            "POST /webmention HTTP/1.0\r\nHost: localhost\r\n\
             Content-Type: application/x-www-form-urlencoded\r\n\
             Content-Length: {}\r\n\r\n{body}",
            body.len()
        );
        http(addr, &request).await
    };

    // Válida: 202 + Location de estado, e o estado responde.
    let (status, raw) = post(format!(
        "source=http%3A%2F%2F{fixture_addr}%2Fsource&target=https%3A%2F%2Flumen.pink%2Fnotes%2Fola"
    ))
    .await;
    assert_eq!(status, 202, "{raw}");
    assert!(raw.contains("/webmention/wm-"), "{raw}");
    let id = raw
        .split("/webmention/")
        .nth(1)
        .and_then(|rest| {
            rest.split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
                .next()
        })
        .unwrap()
        .to_string();
    let (status, raw) = http(
        addr,
        &format!("GET /webmention/{id} HTTP/1.0\r\nHost: localhost\r\n\r\n"),
    )
    .await;
    assert_eq!(status, 200, "{raw}");
    assert!(raw.contains("pending"), "{raw}");

    // Rejeições claras na porta.
    for (body, trecho) in [
        (
            "source=https://maria.exemplo/x&target=https://lumen.pink/notes/nao-existe",
            "desconhecido",
        ),
        (
            "source=https://maria.exemplo/x&target=https://lumen.pink/notes/segredo",
            "desconhecido",
        ),
        (
            "source=https://lumen.pink/notes/ola&target=https://lumen.pink/notes/ola",
            "mesma URL",
        ),
        (
            "source=ftp://maria.exemplo/x&target=https://lumen.pink/notes/ola",
            "esquema",
        ),
        ("source=https://maria.exemplo/x", "source e target"),
    ] {
        let encoded = body.replace(':', "%3A").replace('/', "%2F");
        let (status, raw) = post(encoded).await;
        assert_eq!(status, 400, "{body}: {raw}");
        assert!(raw.contains(trecho), "{body}: {raw}");
    }

    // Anúncio: Link header e <link> na página da entrada.
    let (status, raw) = http(addr, "GET /notes/ola HTTP/1.0\r\nHost: localhost\r\n\r\n").await;
    assert_eq!(status, 200, "{raw}");
    assert!(
        raw.to_lowercase()
            .contains("link: <https://lumen.pink/webmention>; rel=\"webmention\""),
        "{raw}"
    );
    assert!(
        raw.contains(r#"<link rel="webmention" href="https://lumen.pink/webmention">"#),
        "{raw}"
    );
}
