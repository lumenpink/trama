//! Micropub — endpoint de mídia e posts com foto (#41,
//! SPEC-017): o upload pelo media endpoint cai no MESMO pipeline
//! da `trama-media` que o painel usa, atrás da régua `api_auth`
//! com escopo `media:upload`, e a foto criada pelo Micropub cai
//! no mesmo `compose::create_entry` das fotos do painel — com o
//! alt obrigatório barrado pelo validador do core.

use std::io::Cursor;
use std::path::PathBuf;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use trama_media::MediaStore;
use trama_server::{router_with_media, GuardedFetcher};
use trama_storage_sqlite::{ActorProfile, SqliteStore};

const NOW: &str = "2026-12-15T12:00:00Z";
const BASE: &str = "https://lumen.pink";
const CLIENT: &str = "https://cliente.exemplo/";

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

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "trama-micropub-media-{}-{}",
        name,
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

async fn serve(store: SqliteStore, media_dir: PathBuf) -> std::net::SocketAddr {
    let router = router_with_media(
        store,
        GuardedFetcher::new(),
        false,
        None,
        None,
        Some(MediaStore::new(media_dir)),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    addr
}

// ---- Cliente HTTP cru com corpo binário -----------------------------------

struct HttpResult {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl HttpResult {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
    fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.text())
            .unwrap_or_else(|_| panic!("corpo não é JSON: {}", self.text()))
    }
}

async fn request(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    authorization: Option<&str>,
    content_type: Option<&str>,
    body: &[u8],
) -> HttpResult {
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let mut raw = format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n");
    if let Some(value) = authorization {
        raw.push_str(&format!("Authorization: {value}\r\n"));
    }
    if method == "POST" || !body.is_empty() {
        raw.push_str(&format!(
            "Content-Type: {}\r\nContent-Length: {}\r\n",
            content_type.unwrap_or("application/x-www-form-urlencoded"),
            body.len()
        ));
    }
    raw.push_str("\r\n");
    stream.write_all(raw.as_bytes()).await.unwrap();
    stream.write_all(body).await.unwrap();
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).await.unwrap();
    let split = buf
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .unwrap();
    let head = String::from_utf8_lossy(&buf[..split]).into_owned();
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
        body: buf[split + 4..].to_vec(),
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

fn jpeg_bytes(width: u32, height: u32) -> Vec<u8> {
    let img = image::DynamicImage::new_rgb8(width, height);
    let mut buf = Vec::new();
    img.write_to(&mut Cursor::new(&mut buf), image::ImageFormat::Jpeg)
        .unwrap();
    buf
}

fn multipart_file(file_name: &str, file: &[u8]) -> Vec<u8> {
    let boundary = "----trama-micropub-teste";
    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; \
             filename=\"{file_name}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(file);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    body
}

const MULTIPART_CT: &str = "multipart/form-data; boundary=----trama-micropub-teste";

async fn upload(
    addr: std::net::SocketAddr,
    authorization: Option<&str>,
    file_name: &str,
    file: &[u8],
) -> HttpResult {
    request(
        addr,
        "POST",
        "/micropub/media",
        authorization,
        Some(MULTIPART_CT),
        &multipart_file(file_name, file),
    )
    .await
}

async fn get(addr: std::net::SocketAddr, path: &str) -> HttpResult {
    request(addr, "GET", path, None, None, &[]).await
}

fn path_of(url: &str) -> &str {
    url.strip_prefix(BASE).unwrap_or(url)
}

/// Sobe um JPEG e devolve a URL pública da mídia gravada.
async fn upload_jpeg(addr: std::net::SocketAddr, token: &str) -> String {
    let uploaded = upload(addr, Some(&bearer(token)), "foto.jpg", &jpeg_bytes(8, 4)).await;
    assert_eq!(uploaded.status, 201, "{}", uploaded.text());
    uploaded
        .header("location")
        .expect("201 do media endpoint sem Location")
        .to_string()
}

// ---- O endpoint de mídia ----------------------------------------------------

#[tokio::test]
async fn upload_devolve_location_servivel_pelo_caminho_existente() {
    let store = store();
    let media_token = token(&store, &["media:upload"]);
    let dir = temp_dir("upload");
    let addr = serve(store, dir).await;

    let location = upload_jpeg(addr, &media_token).await;
    assert!(
        location.starts_with(&format!("{BASE}/media/")) && location.ends_with(".jpg"),
        "Location inesperado: {location}"
    );

    // A URL devolvida é servida pelo caminho de sempre, com os
    // bytes processados (JPEG re-encodado pelo pipeline).
    let served = get(addr, path_of(&location)).await;
    assert_eq!(served.status, 200, "{}", served.text());
    assert_eq!(
        served.header("content-type"),
        Some("image/jpeg"),
        "{:?}",
        served.headers
    );
    assert!(
        served.body.starts_with(&[0xFF, 0xD8, 0xFF]),
        "mídia servida não é o JPEG processado"
    );
}

#[tokio::test]
async fn upload_sem_token_e_401_e_sem_escopo_e_403() {
    let store = store();
    let write_token = token(&store, &["post:write"]);
    let addr = serve(store, temp_dir("regua")).await;

    let sem_token = upload(addr, None, "foto.jpg", &jpeg_bytes(8, 4)).await;
    assert_eq!(sem_token.status, 401, "{}", sem_token.text());
    assert_eq!(sem_token.json()["error"], "invalid_token");

    let sem_escopo = upload(
        addr,
        Some(&bearer(&write_token)),
        "foto.jpg",
        &jpeg_bytes(8, 4),
    )
    .await;
    assert_eq!(sem_escopo.status, 403, "{}", sem_escopo.text());
    let json = sem_escopo.json();
    assert_eq!(json["error"], "insufficient_scope");
    assert_eq!(json["scope"], "media:upload");
}

#[tokio::test]
async fn upload_svg_e_recusado_com_erro_nomeado_e_nada_gravado() {
    let store = store();
    let media_token = token(&store, &["media:upload"]);
    let dir = temp_dir("svg");
    let addr = serve(store, dir.clone()).await;

    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>"#;
    let result = upload(addr, Some(&bearer(&media_token)), "icone.svg", svg).await;
    assert_eq!(result.status, 400, "{}", result.text());
    let json = result.json();
    assert_eq!(json["error"], "invalid_request");
    assert!(
        json["error_description"]
            .as_str()
            .is_some_and(|d| d.contains("SVG")),
        "erro sem nomear a recusa: {}",
        result.text()
    );
    assert_eq!(
        std::fs::read_dir(&dir).unwrap().count(),
        0,
        "SVG recusado mas algo foi gravado"
    );
}

#[tokio::test]
async fn q_config_anuncia_media_endpoint() {
    let store = store();
    let any_token = token(&store, &["post:write"]);
    let addr = serve(store, temp_dir("config")).await;

    let result = request(
        addr,
        "GET",
        "/micropub?q=config",
        Some(&bearer(&any_token)),
        None,
        &[],
    )
    .await;
    assert_eq!(result.status, 200, "{}", result.text());
    let json = result.json();
    assert_eq!(
        json["media-endpoint"],
        format!("{BASE}/micropub/media"),
        "{}",
        result.text()
    );
    let types: Vec<&str> = json["post-types"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item["type"].as_str())
                .collect()
        })
        .unwrap_or_default();
    assert!(
        types.contains(&"photo"),
        "post-types sem photo: {}",
        result.text()
    );
}

// ---- Criação de foto --------------------------------------------------------

#[tokio::test]
async fn foto_por_form_com_alt_aparece_na_pagina_canonica() {
    let store = store();
    let media_token = token(&store, &["media:upload"]);
    let write_token = token(&store, &["post:write"]);
    let addr = serve(store.clone(), temp_dir("foto-form")).await;
    let media_url = upload_jpeg(addr, &media_token).await;

    let created = request(
        addr,
        "POST",
        "/micropub",
        Some(&bearer(&write_token)),
        Some("application/x-www-form-urlencoded"),
        form_body(&[
            ("h", "entry"),
            ("content", "Tobias dormindo no sofá"),
            ("photo", &media_url),
            ("photo_alt", "gato laranja dormindo no sofá"),
        ])
        .as_bytes(),
    )
    .await;
    assert_eq!(created.status, 201, "{}", created.text());
    let location = created.header("location").expect("201 sem Location");
    // O slug é o do `slugify` da casa: desde o #80 a letra acentuada
    // translitera pro correlato ASCII — "sofá" vira "sofa".
    assert_eq!(location, format!("{BASE}/photos/tobias-dormindo-no-sofa"));

    let page = get(addr, path_of(location)).await;
    assert_eq!(page.status, 200, "{}", page.text());
    assert!(page.text().contains("u-photo"), "{}", page.text());
    assert!(
        page.text().contains("gato laranja dormindo no sofá"),
        "{}",
        page.text()
    );
    assert!(page.text().contains(path_of(&media_url)), "{}", page.text());

    let entries = store.recent_entries(10).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].entry_type, trama_core::EntryType::Photo);
    assert_eq!(entries[0].attachments.len(), 1);
    assert_eq!(
        entries[0].attachments[0].alt_text.as_deref(),
        Some("gato laranja dormindo no sofá")
    );
    // O miolo enriqueceu os metadados reais da mídia local.
    assert_eq!(entries[0].attachments[0].width, Some(8));
    assert_eq!(entries[0].attachments[0].height, Some(4));
}

#[tokio::test]
async fn foto_por_json_com_objeto_value_alt() {
    let store = store();
    let media_token = token(&store, &["media:upload"]);
    let write_token = token(&store, &["post:write"]);
    let addr = serve(store.clone(), temp_dir("foto-json")).await;
    let media_url = upload_jpeg(addr, &media_token).await;

    let created = request(
        addr,
        "POST",
        "/micropub",
        Some(&bearer(&write_token)),
        Some("application/json"),
        serde_json::json!({
            "type": ["h-entry"],
            "properties": {
                "content": ["Foto via JSON"],
                "photo": [{ "value": media_url, "alt": "descrição da foto" }],
            },
        })
        .to_string()
        .as_bytes(),
    )
    .await;
    assert_eq!(created.status, 201, "{}", created.text());
    let location = created.header("location").expect("201 sem Location");
    assert!(
        location.starts_with(&format!("{BASE}/photos/")),
        "Location inesperado: {location}"
    );

    let page = get(addr, path_of(location)).await;
    assert_eq!(page.status, 200, "{}", page.text());
    assert!(page.text().contains("descrição da foto"), "{}", page.text());

    let entries = store.recent_entries(10).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].entry_type, trama_core::EntryType::Photo);
    assert_eq!(
        entries[0].attachments[0].alt_text.as_deref(),
        Some("descrição da foto")
    );
}

#[tokio::test]
async fn foto_sem_alt_e_400_e_nada_e_criado() {
    let store = store();
    let media_token = token(&store, &["media:upload"]);
    let write_token = token(&store, &["post:write"]);
    let addr = serve(store.clone(), temp_dir("foto-sem-alt")).await;
    let media_url = upload_jpeg(addr, &media_token).await;

    // Form sem photo_alt.
    let by_form = request(
        addr,
        "POST",
        "/micropub",
        Some(&bearer(&write_token)),
        Some("application/x-www-form-urlencoded"),
        form_body(&[
            ("h", "entry"),
            ("content", "foto sem alt"),
            ("photo", &media_url),
        ])
        .as_bytes(),
    )
    .await;
    assert_eq!(by_form.status, 400, "{}", by_form.text());
    assert_eq!(by_form.json()["error"], "invalid_request");

    // JSON com a foto em texto puro (sem o objeto com alt).
    let by_json = request(
        addr,
        "POST",
        "/micropub",
        Some(&bearer(&write_token)),
        Some("application/json"),
        serde_json::json!({
            "type": ["h-entry"],
            "properties": {
                "content": ["foto sem alt"],
                "photo": [media_url],
            },
        })
        .to_string()
        .as_bytes(),
    )
    .await;
    assert_eq!(by_json.status, 400, "{}", by_json.text());
    assert_eq!(by_json.json()["error"], "invalid_request");

    assert!(
        store.recent_entries(10).unwrap().is_empty(),
        "foto sem alt mas algo foi criado"
    );
}
