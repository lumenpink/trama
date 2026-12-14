//! Mídia local (#12, SPEC-010) por HTTP de verdade: upload pelo
//! compositor logado, arquivo servido por hash com cache imutável,
//! traversal recusado, anexo local na página (u-photo) e no objeto
//! ActivityPub (attachment).

use std::io::Cursor;
use std::path::PathBuf;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use trama_identity::SessionSigner;
use trama_media::MediaStore;
use trama_server::{router_with_media, GuardedFetcher};
use trama_storage_sqlite::{ActorProfile, SqliteStore};

const NOW: &str = "2026-12-13T12:00:00Z";
const PASSWORD: &str = "senha-forte-123";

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

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "trama-server-media-{}-{}",
        name,
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn store_with_password() -> SqliteStore {
    let store = SqliteStore::open_in_memory().unwrap();
    store.save_actor_profile(&profile()).unwrap();
    trama_identity::set_initial_password(&store, PASSWORD, NOW).unwrap();
    store
}

async fn serve(store: SqliteStore, media: MediaStore) -> std::net::SocketAddr {
    let router = router_with_media(
        store,
        GuardedFetcher::new(),
        false,
        None,
        Some(SessionSigner::from_secret(vec![9u8; 32]).unwrap()),
        Some(media),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    addr
}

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
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

async fn request(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    cookie: Option<&str>,
    content_type: Option<&str>,
    body: Option<&[u8]>,
    extra_headers: &[(&str, &str)],
) -> HttpResult {
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let mut raw = format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n");
    if let Some(cookie) = cookie {
        raw.push_str(&format!("Cookie: {cookie}\r\n"));
    }
    for (name, value) in extra_headers {
        raw.push_str(&format!("{name}: {value}\r\n"));
    }
    if let Some(body) = body {
        raw.push_str(&format!(
            "Content-Type: {}\r\nContent-Length: {}\r\n",
            content_type.unwrap_or("application/x-www-form-urlencoded"),
            body.len()
        ));
    }
    raw.push_str("\r\n");
    stream.write_all(raw.as_bytes()).await.unwrap();
    if let Some(body) = body {
        stream.write_all(body).await.unwrap();
    }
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

async fn login(addr: std::net::SocketAddr) -> String {
    let page = request(addr, "GET", "/admin/login", None, None, None, &[]).await;
    assert_eq!(page.status, 200, "{}", page.text());
    let csrf = hidden_value(&page.text(), "csrf").expect("csrf no login");
    let csrf_cookie = page.cookie("trama_csrf").expect("cookie csrf");
    let body = form_body(&[("password", PASSWORD), ("csrf", &csrf)]);
    let result = request(
        addr,
        "POST",
        "/admin/login",
        Some(&format!("trama_csrf={csrf_cookie}")),
        None,
        Some(body.as_bytes()),
        &[],
    )
    .await;
    assert_eq!(result.status, 303, "{}", result.text());
    let session = result.cookie("trama_session").expect("cookie de sessão");
    format!("trama_session={session}")
}

async fn session_csrf(addr: std::net::SocketAddr, cookie: &str) -> String {
    let page = request(addr, "GET", "/admin/compose", Some(cookie), None, None, &[]).await;
    assert_eq!(page.status, 200, "{}", page.text());
    hidden_value(&page.text(), "csrf").expect("csrf de sessão")
}

fn jpeg_bytes(width: u32, height: u32) -> Vec<u8> {
    let img = image::DynamicImage::new_rgb8(width, height);
    let mut buf = Vec::new();
    img.write_to(&mut Cursor::new(&mut buf), image::ImageFormat::Jpeg)
        .unwrap();
    buf
}

fn multipart_body(csrf: &str, alt: &str, file_name: &str, file: &[u8]) -> Vec<u8> {
    let boundary = "----trama-teste";
    let mut body = Vec::new();
    for (name, value) in [("csrf", csrf), ("alt", alt)] {
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    }
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{file_name}\"\r\nContent-Type: image/png\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(file);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    body
}

#[tokio::test]
async fn upload_no_compositor_vira_foto_local_na_pagina_e_no_activitypub() {
    let media = MediaStore::new(temp_dir("upload"));
    let store = store_with_password();
    let addr = serve(store.clone(), media).await;
    let cookie = login(addr).await;
    let csrf = session_csrf(addr, &cookie).await;

    // Upload: JPEG disfarçado de "foto.png" com Content-Type image/png —
    // o pipeline ignora nome e tipo declarado e grava pelo conteúdo.
    let body = multipart_body(&csrf, "gata no telhado", "foto.png", &jpeg_bytes(8, 4));
    let uploaded = request(
        addr,
        "POST",
        "/admin/media/upload",
        Some(&cookie),
        Some("multipart/form-data; boundary=----trama-teste"),
        Some(&body),
        &[],
    )
    .await;
    assert_eq!(uploaded.status, 303, "{}", uploaded.text());
    let location = uploaded.header("location").expect("redirect").to_string();
    assert!(location.contains("photo_url="), "{location}");
    // A URL local volta no redirect, já com .jpg do conteúdo real.
    let photo_url_encoded = location
        .split("photo_url=")
        .nth(1)
        .and_then(|rest| rest.split('&').next())
        .expect("photo_url no redirect");
    let photo_url = percent_decode(photo_url_encoded);
    assert!(photo_url.contains("/media/"), "{photo_url}");
    assert!(photo_url.ends_with(".jpg"), "{photo_url}");

    // Compor a foto com a URL local devolvida.
    let form = form_body(&[
        ("csrf", &csrf),
        ("entry_type", "photo"),
        ("title", "Gata"),
        ("body", "no telhado"),
        ("photo_url", &photo_url),
        ("photo_alt", "gata no telhado"),
        ("visibility", "public"),
    ]);
    let composed = request(
        addr,
        "POST",
        "/admin/compose",
        Some(&cookie),
        None,
        Some(form.as_bytes()),
        &[],
    )
    .await;
    assert_eq!(composed.status, 303, "{}", composed.text());

    // O anexo gravado carrega hash, dimensões e mime reais.
    let entry = store
        .recent_entries(10)
        .unwrap()
        .into_iter()
        .find(|entry| entry.entry_type == trama_core::EntryType::Photo)
        .expect("entrada photo gravada");
    let attachment = &entry.attachments[0];
    assert_eq!(attachment.url, photo_url);
    assert_eq!(attachment.mime_type, "image/jpeg");
    assert_eq!((attachment.width, attachment.height), (Some(8), Some(4)));
    assert!(attachment.sha256.is_some(), "anexo sem hash da mídia local");

    // Página pública: u-photo com a URL local e o alt.
    let path = format!(
        "/{}",
        entry
            .canonical_url
            .trim_start_matches("https://lumen.pink/")
    );
    let page = request(addr, "GET", &path, None, None, None, &[]).await;
    assert_eq!(page.status, 200, "{}", page.text());
    assert!(page.text().contains("u-photo"), "{}", page.text());
    assert!(page.text().contains("/media/"), "{}", page.text());
    assert!(page.text().contains("gata no telhado"));

    // Objeto ActivityPub: attachment com a mesma URL e o alt em name.
    let ap = request(
        addr,
        "GET",
        &path,
        None,
        None,
        None,
        &[("Accept", "application/activity+json")],
    )
    .await;
    assert_eq!(ap.status, 200, "{}", ap.text());
    let json: serde_json::Value = serde_json::from_slice(&ap.body).unwrap();
    let attachment = &json["attachment"][0];
    assert_eq!(attachment["url"], serde_json::json!(photo_url));
    assert_eq!(attachment["mediaType"], serde_json::json!("image/jpeg"));
    assert_eq!(attachment["name"], serde_json::json!("gata no telhado"));

    // E o arquivo em si é servido por /media com cache imutável.
    let file_name = photo_url.rsplit('/').next().unwrap();
    let served = request(
        addr,
        "GET",
        &format!("/media/{file_name}"),
        None,
        None,
        None,
        &[],
    )
    .await;
    assert_eq!(served.status, 200);
    assert_eq!(served.header("content-type"), Some("image/jpeg"));
    assert!(served
        .header("cache-control")
        .unwrap_or_default()
        .contains("immutable"));
    assert!(!served.body.is_empty());
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("zz");
            if let Ok(byte) = u8::from_str_radix(hex, 16) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[tokio::test]
async fn media_servida_por_hash_e_traversal_recusado() {
    let media = MediaStore::new(temp_dir("serve"));
    let png = {
        let img = image::DynamicImage::new_rgb8(4, 4);
        let mut buf = Vec::new();
        img.write_to(&mut Cursor::new(&mut buf), image::ImageFormat::Png)
            .unwrap();
        buf
    };
    let stored = media.store(&png).unwrap();
    let gravado_no_disco = std::fs::read(media.root().join(&stored.file_name)).unwrap();
    let addr = serve(store_with_password(), media).await;

    let ok = request(addr, "GET", &stored.url_path(), None, None, None, &[]).await;
    assert_eq!(ok.status, 200);
    assert_eq!(ok.header("content-type"), Some("image/png"));
    // A servida é exatamente a versão gravada (re-encodada, sem EXIF).
    assert_eq!(ok.body, gravado_no_disco);

    let thumb = request(
        addr,
        "GET",
        stored.thumb_url_path().as_ref().unwrap(),
        None,
        None,
        None,
        &[],
    )
    .await;
    assert_eq!(thumb.status, 200);

    // Traversal e nomes fora do padrão: 404, sem vazar nada.
    for path in [
        "/media/../segredo.png",
        "/media/%2e%2e%2fetc%2fpasswd",
        "/media/nao-e-hash.png",
        &format!("/media/{}.png", "1".repeat(64)),
        "/media/",
    ] {
        let result = request(addr, "GET", path, None, None, None, &[]).await;
        assert_eq!(result.status, 404, "path {path} devia ser 404");
    }
}

#[tokio::test]
async fn upload_sem_login_redireciona_e_svg_logado_e_recusado() {
    let dir = temp_dir("recusa");
    let media = MediaStore::new(&dir);
    let addr = serve(store_with_password(), media).await;

    // Sem login: redirect para o login, nada gravado.
    let body = multipart_body("qualquer", "x", "foto.jpg", &jpeg_bytes(4, 4));
    let anon = request(
        addr,
        "POST",
        "/admin/media/upload",
        None,
        Some("multipart/form-data; boundary=----trama-teste"),
        Some(&body),
        &[],
    )
    .await;
    assert_eq!(anon.status, 303);
    assert!(anon
        .header("location")
        .unwrap_or_default()
        .contains("/admin/login"));

    // Logado, SVG é recusado com 422 e o diretório segue vazio.
    let cookie = login(addr).await;
    let csrf = session_csrf(addr, &cookie).await;
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>"#;
    let body = multipart_body(&csrf, "x", "foto.svg", svg);
    let refused = request(
        addr,
        "POST",
        "/admin/media/upload",
        Some(&cookie),
        Some("multipart/form-data; boundary=----trama-teste"),
        Some(&body),
        &[],
    )
    .await;
    assert_eq!(refused.status, 422, "{}", refused.text());
    assert!(refused.text().contains("SVG"));
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
}
