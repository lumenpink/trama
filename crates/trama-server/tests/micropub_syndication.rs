//! Micropub — escrita da propriedade `syndication` (#76,
//! SPEC-028): o create como um cliente real declara as URLs das
//! cópias já publicadas (POSSE retroativo) e elas persistem —
//! `q=source` devolve a propriedade e a página da entrada
//! renderiza os `u-syndication`. URL inválida é erro nomeado e
//! não cria nada. No update, `add`/`replace`/`delete` governam o
//! conjunto declarado sem tocar nos registros de pipeline.

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use trama_core::{Protocol, SyndicationRecord, SyndicationStatus};
use trama_server::{router_with_fetcher, GuardedFetcher};
use trama_storage_sqlite::{ActorProfile, SqliteStore};

const NOW: &str = "2026-12-20T12:00:00Z";
const BASE: &str = "https://lumen.pink";
const CLIENT: &str = "https://cliente.exemplo/";

// As URLs reais das cópias do post do Nemo — o caso vivo do
// #73/#92 (as mesmas dos testes de renderização do #85).
const INSTA: &str = "https://www.instagram.com/p/DhEdk2Oj9uK/";
const THREADS: &str = "https://www.threads.com/@lumenpink/post/DhEdrRTj2tB";
const FACE: &str =
    "https://facebook.com/100083960546362/posts/pfbid02HHntSKDbkCBQ3wG6BfMVhHECAjBet1PvbKvTNgFQKtX4H5o2aBZApoZBWgEA6US9l/";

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

fn indieauth_token(store: &SqliteStore, scopes: &[&str]) -> String {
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
    let app = router_with_fetcher(store, GuardedFetcher::new(), false);
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    addr
}

// ---- Cliente HTTP cru (mesmo padrão dos testes de micropub) ----------------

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
    fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.body)
            .unwrap_or_else(|_| panic!("corpo não é JSON: {}", self.body))
    }
}

async fn request(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    authorization: Option<&str>,
    content_type: Option<&str>,
    body: &str,
) -> HttpResult {
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let mut raw_request =
        format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n");
    if let Some(value) = authorization {
        raw_request.push_str(&format!("Authorization: {value}\r\n"));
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

async fn post_form(
    addr: std::net::SocketAddr,
    authorization: Option<&str>,
    fields: &[(&str, &str)],
) -> HttpResult {
    request(
        addr,
        "POST",
        "/micropub",
        authorization,
        Some("application/x-www-form-urlencoded"),
        &form_body(fields),
    )
    .await
}

async fn post_json(
    addr: std::net::SocketAddr,
    authorization: Option<&str>,
    json: &serde_json::Value,
) -> HttpResult {
    request(
        addr,
        "POST",
        "/micropub",
        authorization,
        Some("application/json"),
        &json.to_string(),
    )
    .await
}

async fn get(addr: std::net::SocketAddr, path: &str) -> HttpResult {
    request(addr, "GET", path, None, None, "").await
}

async fn q_source(addr: std::net::SocketAddr, token: &str, url: &str) -> HttpResult {
    let path = format!("/micropub?q=source&url={}", urlencode(url));
    request(addr, "GET", &path, Some(&bearer(token)), None, "").await
}

/// A lista `syndication` que o `q=source` devolve para a URL.
async fn syndication_no_source(addr: std::net::SocketAddr, token: &str, url: &str) -> Vec<String> {
    let source = q_source(addr, token, url).await;
    assert_eq!(source.status, 200, "{}", source.body);
    let json = source.json();
    json["properties"]["syndication"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn path_of(url: &str) -> &str {
    url.strip_prefix(BASE).unwrap_or(url)
}

/// Cria a nota do caso de teste (#73) como um cliente real faria:
/// JSON completo, com foto e as três URLs de sindicação.
async fn cria_nota_do_nemo(addr: std::net::SocketAddr, token: &str) -> String {
    let created = post_json(
        addr,
        Some(&bearer(token)),
        &serde_json::json!({
            "type": ["h-entry"],
            "properties": {
                "content": ["Eu não resisto a nós dois."],
                "photo": [{
                    "value": "https://lumen.pink/media/nemo.png",
                    "alt": "Arte em meia-tinta com o Nemo, gato preto"
                }],
                "syndication": [INSTA, THREADS, FACE],
            }
        }),
    )
    .await;
    assert_eq!(created.status, 201, "{}", created.body);
    created.header("location").unwrap().to_string()
}

// ---- Criação ----------------------------------------------------------------

#[tokio::test]
async fn create_json_com_syndication_persiste_no_source_e_na_pagina() {
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let addr = serve(store).await;

    let url = cria_nota_do_nemo(addr, &token).await;

    // O `q=source` devolve a propriedade, na ordem declarada.
    assert_eq!(
        syndication_no_source(addr, &token, &url).await,
        vec![INSTA.to_string(), THREADS.to_string(), FACE.to_string()],
    );

    // E a página da entrada renderiza os três `u-syndication`.
    let page = get(addr, path_of(&url)).await;
    assert_eq!(page.status, 200, "{}", page.body);
    for alvo in [INSTA, THREADS, FACE] {
        assert!(
            page.body.contains(&format!(
                "u-syndication\" rel=\"syndication\" href=\"{alvo}\""
            )),
            "página sem u-syndication para {alvo}: {}",
            page.body
        );
    }
}

#[tokio::test]
async fn create_form_com_syndication_persiste_no_source() {
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let addr = serve(store).await;

    let created = post_form(
        addr,
        Some(&bearer(&token)),
        &[
            ("h", "entry"),
            ("content", "nota sindicada por form"),
            ("syndication[]", INSTA),
            ("syndication[]", THREADS),
        ],
    )
    .await;
    assert_eq!(created.status, 201, "{}", created.body);
    let url = created.header("location").unwrap().to_string();

    assert_eq!(
        syndication_no_source(addr, &token, &url).await,
        vec![INSTA.to_string(), THREADS.to_string()],
    );
}

#[tokio::test]
async fn create_com_url_de_syndication_invalida_e_erro_nomeado_e_nao_cria() {
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let addr = serve(store).await;

    let created = post_json(
        addr,
        Some(&bearer(&token)),
        &serde_json::json!({
            "type": ["h-entry"],
            "properties": {
                "content": ["nota que nao devia nascer"],
                "syndication": [INSTA, "sem-esquema"],
            }
        }),
    )
    .await;
    assert_eq!(created.status, 400, "{}", created.body);
    let error = created.json();
    assert_eq!(error["error"], "invalid_request", "{}", created.body);
    assert!(
        error["error_description"]
            .as_str()
            .unwrap_or_default()
            .contains("syndicated"),
        "erro devia nomear o campo: {}",
        created.body
    );

    // Nada foi criado: a home não mostra a nota.
    let home = get(addr, "/").await;
    assert!(
        !home.body.contains("nota que nao devia nascer"),
        "{}",
        home.body
    );
}

// ---- Update -----------------------------------------------------------------

#[tokio::test]
async fn update_add_replace_e_delete_governam_o_conjunto_declarado() {
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let addr = serve(store).await;
    let url = cria_nota_do_nemo(addr, &token).await;

    // add: anexa sem duplicar (INSTA já está; entra a do Mastodon).
    const MASTODON: &str = "https://mastodon.exemplo/@lumen/114";
    let updated = post_json(
        addr,
        Some(&bearer(&token)),
        &serde_json::json!({
            "action": "update",
            "url": url,
            "add": { "syndication": [INSTA, MASTODON] }
        }),
    )
    .await;
    assert_eq!(updated.status, 204, "{}", updated.body);
    let mut atual = syndication_no_source(addr, &token, &url).await;
    atual.sort();
    let mut esperado = vec![
        INSTA.to_string(),
        THREADS.to_string(),
        FACE.to_string(),
        MASTODON.to_string(),
    ];
    esperado.sort();
    assert_eq!(atual, esperado);

    // replace: o conjunto declarado passa a ser só o valor novo.
    const NOVO: &str = "https://bsky.app/profile/lumen/post/1";
    let updated = post_json(
        addr,
        Some(&bearer(&token)),
        &serde_json::json!({
            "action": "update",
            "url": url,
            "replace": { "syndication": [NOVO] }
        }),
    )
    .await;
    assert_eq!(updated.status, 204, "{}", updated.body);
    assert_eq!(
        syndication_no_source(addr, &token, &url).await,
        vec![NOVO.to_string()],
    );
    let page = get(addr, path_of(&url)).await;
    assert!(page.body.contains(NOVO), "{}", page.body);
    assert!(!page.body.contains(INSTA), "{}", page.body);

    // delete com valor: remove aquele; delete sem valor: esvazia.
    let updated = post_json(
        addr,
        Some(&bearer(&token)),
        &serde_json::json!({
            "action": "update",
            "url": url,
            "add": { "syndication": [INSTA] }
        }),
    )
    .await;
    assert_eq!(updated.status, 204, "{}", updated.body);
    let updated = post_json(
        addr,
        Some(&bearer(&token)),
        &serde_json::json!({
            "action": "update",
            "url": url,
            "delete": { "syndication": [INSTA] }
        }),
    )
    .await;
    assert_eq!(updated.status, 204, "{}", updated.body);
    assert_eq!(
        syndication_no_source(addr, &token, &url).await,
        vec![NOVO.to_string()],
    );
    let updated = post_json(
        addr,
        Some(&bearer(&token)),
        &serde_json::json!({
            "action": "update",
            "url": url,
            "delete": ["syndication"]
        }),
    )
    .await;
    assert_eq!(updated.status, 204, "{}", updated.body);
    assert!(syndication_no_source(addr, &token, &url).await.is_empty());
}

#[tokio::test]
async fn update_de_syndication_nao_toca_registro_de_pipeline() {
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let consulta = store.clone();
    let addr = serve(store).await;
    let url = cria_nota_do_nemo(addr, &token).await;

    // Um registro de pipeline (ActivityPub) gravado pela porta
    // própria, como a federação faria: não é declaração via
    // Micropub e o update de `syndication` não pode tocá-lo.
    const AP_URL: &str = "https://lumen.pink/ap/objects/nemo";
    let (entry, _) = consulta
        .entry_by_canonical_url_including_deleted(&url)
        .unwrap()
        .unwrap();
    consulta
        .record_syndication(
            &entry.id,
            &SyndicationRecord {
                protocol: Protocol::ActivityPub,
                external_id: AP_URL.to_string(),
                external_cid: None,
                public_url: None,
                status: SyndicationStatus::Published,
                synced_at: NOW.to_string(),
            },
        )
        .unwrap();

    const NOVO: &str = "https://bsky.app/profile/lumen/post/2";
    let updated = post_json(
        addr,
        Some(&bearer(&token)),
        &serde_json::json!({
            "action": "update",
            "url": url,
            "replace": { "syndication": [NOVO] }
        }),
    )
    .await;
    assert_eq!(updated.status, 204, "{}", updated.body);

    let mut atual = syndication_no_source(addr, &token, &url).await;
    atual.sort();
    let mut esperado = vec![AP_URL.to_string(), NOVO.to_string()];
    esperado.sort();
    assert_eq!(atual, esperado);
}

#[tokio::test]
async fn update_add_sobre_copia_declarada_falha_a_promove() {
    // O conjunto declarado é o dos registros `indie_web`
    // **publicados**: um registro declarado com status `failed`
    // (a cópia ainda não se confirmou) está fora dele. Um `add`
    // da mesma URL a promove — o sync grava o registro de novo,
    // como publicado. Se o conjunto misturasse status (ou
    // protocolo), o `add` seria no-op e a URL nunca apareceria.
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let consulta = store.clone();
    let addr = serve(store).await;
    let url = cria_nota_do_nemo(addr, &token).await;

    const FALHA: &str = "https://mastodon.exemplo/@lumen/999";
    let (entry, _) = consulta
        .entry_by_canonical_url_including_deleted(&url)
        .unwrap()
        .unwrap();
    consulta
        .record_syndication(
            &entry.id,
            &SyndicationRecord {
                protocol: Protocol::IndieWeb,
                external_id: FALHA.to_string(),
                external_cid: None,
                public_url: Some(FALHA.to_string()),
                status: SyndicationStatus::Failed,
                synced_at: NOW.to_string(),
            },
        )
        .unwrap();
    // Falha não é fato público: fora da lista derivada.
    assert!(!syndication_no_source(addr, &token, &url)
        .await
        .contains(&FALHA.to_string()));

    let updated = post_json(
        addr,
        Some(&bearer(&token)),
        &serde_json::json!({
            "action": "update",
            "url": url,
            "add": { "syndication": [FALHA] }
        }),
    )
    .await;
    assert_eq!(updated.status, 204, "{}", updated.body);
    assert!(
        syndication_no_source(addr, &token, &url)
            .await
            .contains(&FALHA.to_string()),
        "o add devia promover a cópia declarada"
    );
}

#[tokio::test]
async fn update_com_url_de_syndication_invalida_e_erro_nomeado() {
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let addr = serve(store).await;
    let url = cria_nota_do_nemo(addr, &token).await;

    let updated = post_json(
        addr,
        Some(&bearer(&token)),
        &serde_json::json!({
            "action": "update",
            "url": url,
            "add": { "syndication": ["sem-esquema"] }
        }),
    )
    .await;
    assert_eq!(updated.status, 400, "{}", updated.body);

    // O conjunto declarado segue intacto.
    assert_eq!(
        syndication_no_source(addr, &token, &url).await,
        vec![INSTA.to_string(), THREADS.to_string(), FACE.to_string()],
    );
}

// ---- Repost após soft delete e create atômico (#92, SPEC-033) -----------------

/// Apaga a entrada pelo Micropub, como no fluxo vivo do repost.
async fn apaga_pelo_micropub(addr: std::net::SocketAddr, token: &str, url: &str) {
    let deleted = post_json(
        addr,
        Some(&bearer(token)),
        &serde_json::json!({ "action": "delete", "url": url }),
    )
    .await;
    assert_eq!(deleted.status, 204, "{}", deleted.body);
}

#[tokio::test]
async fn repost_apos_apagar_redeclara_as_mesmas_copias() {
    // A prova viva do #92 como roteiro: a entrada A (a versão
    // antiga do post, endereço mutilado) nasce com as três
    // cópias, é apagada (soft) e o repost B — o post com o
    // endereço corrigido — declara as mesmas URLs. Antes do
    // conserto, o create de B devolvia 500: a UNIQUE
    // (protocol, external_id) seguia ocupada pelas linhas da
    // entrada apagada. (Repost de slug idêntico ao do tombstone
    // é outra parede — a UNIQUE de slug/canônica da própria
    // `entries` — e fica fora desta fatia: é o que permite ao
    // undelete restaurar a entrada no endereço original.)
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let addr = serve(store).await;

    let created_a = post_json(
        addr,
        Some(&bearer(&token)),
        &serde_json::json!({
            "type": ["h-entry"],
            "properties": {
                "content": ["versao antiga do post do Nemo, endereco mutilado"],
                "photo": [{
                    "value": "https://lumen.pink/media/nemo.png",
                    "alt": "Arte em meia-tinta com o Nemo, gato preto"
                }],
                "syndication": [INSTA, THREADS, FACE],
            }
        }),
    )
    .await;
    assert_eq!(created_a.status, 201, "{}", created_a.body);
    let url_a = created_a.header("location").unwrap().to_string();
    apaga_pelo_micropub(addr, &token, &url_a).await;

    let url_b = cria_nota_do_nemo(addr, &token).await;
    assert_eq!(
        syndication_no_source(addr, &token, &url_b).await,
        vec![INSTA.to_string(), THREADS.to_string(), FACE.to_string()],
    );
}

#[tokio::test]
async fn update_add_syndication_em_repost_que_nasceu_sem_copias() {
    // A outra metade da prova viva: o repost nasce sem declarar
    // (o create com cópias falhou) e o `add.syndication` completa
    // — antes do conserto, 500 "falha ao sincronizar as cópias
    // declaradas", porque as linhas eram da entrada apagada.
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let addr = serve(store).await;

    let url_a = cria_nota_do_nemo(addr, &token).await;
    apaga_pelo_micropub(addr, &token, &url_a).await;

    let created_b = post_json(
        addr,
        Some(&bearer(&token)),
        &serde_json::json!({
            "type": ["h-entry"],
            "properties": {
                "content": ["repost do Nemo, ainda sem declarar as copias"],
            }
        }),
    )
    .await;
    assert_eq!(created_b.status, 201, "{}", created_b.body);
    let url_b = created_b.header("location").unwrap().to_string();

    let updated = post_json(
        addr,
        Some(&bearer(&token)),
        &serde_json::json!({
            "action": "update",
            "url": url_b,
            "add": { "syndication": [INSTA, THREADS, FACE] }
        }),
    )
    .await;
    assert_eq!(updated.status, 204, "{}", updated.body);
    let mut atual = syndication_no_source(addr, &token, &url_b).await;
    atual.sort();
    let mut esperado = vec![INSTA.to_string(), THREADS.to_string(), FACE.to_string()];
    esperado.sort();
    assert_eq!(atual, esperado);
}

#[tokio::test]
async fn create_com_copia_de_entrada_viva_falha_sem_gravar_nada() {
    // Atomicidade do create (SPEC-033): a entrada viva A detém o
    // Instagram; B declara [Threads, Instagram] — o Threads
    // gravaria e o Instagram conflita no meio do loop. O create
    // falha nomeado e NADA persiste: nem a entrada, nem o
    // registro do Threads. Antes do conserto, B nascia pela
    // metade, já com o Threads gravado.
    let store = store();
    let token = indieauth_token(&store, &["post:write"]);
    let consulta = store.clone();
    let addr = serve(store).await;

    let created_a = post_json(
        addr,
        Some(&bearer(&token)),
        &serde_json::json!({
            "type": ["h-entry"],
            "properties": {
                "content": ["nota original, dona da copia do Instagram"],
                "syndication": [INSTA],
            }
        }),
    )
    .await;
    assert_eq!(created_a.status, 201, "{}", created_a.body);

    let created_b = post_json(
        addr,
        Some(&bearer(&token)),
        &serde_json::json!({
            "type": ["h-entry"],
            "properties": {
                "content": ["nota que nao devia nascer pela metade"],
                "syndication": [THREADS, INSTA],
            }
        }),
    )
    .await;
    assert_eq!(created_b.status, 500, "{}", created_b.body);
    assert_eq!(
        created_b.json()["error"],
        "server_error",
        "{}",
        created_b.body
    );

    // A entrada não persiste: nem na home, nem na lista de gestão.
    let home = get(addr, "/").await;
    assert!(
        !home.body.contains("nota que nao devia nascer pela metade"),
        "{}",
        home.body
    );
    let list = request(
        addr,
        "GET",
        "/micropub?q=source",
        Some(&bearer(&token)),
        None,
        "",
    )
    .await;
    assert_eq!(list.status, 200, "{}", list.body);
    assert_eq!(list.json()["items"].as_array().unwrap().len(), 1);

    // E o registro do Threads — gravado antes do conflito, no
    // desenho antigo — não ficou órfão apontando para B.
    assert!(consulta
        .resolve_syndication(Protocol::IndieWeb, THREADS)
        .unwrap()
        .is_none());
}
