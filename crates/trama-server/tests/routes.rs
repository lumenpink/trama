use tokio::io::{AsyncReadExt, AsyncWriteExt};
use trama_core::{EntryType, InteractionContext, UniversalEntry, Visibility};
use trama_server::router;
use trama_storage_sqlite::{ActorProfile, SqliteStore};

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
        body_markdown: "Olá, **mundo**.".into(),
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

#[tokio::test]
async fn rotas_publicas_servem_mf2_feeds_e_404_limpo() {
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
            extensions: serde_json::json!({"rel_me": ["https://bsky.app/profile/lumen.pink"]}),
            updated_at: "2026-12-13T12:00:00Z".into(),
        })
        .unwrap();
    store.save_entry(&entry("ola", Visibility::Public)).unwrap();
    store
        .save_entry(&entry("segredo", Visibility::Private))
        .unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, router(store)).await.unwrap();
    });

    let (status, body) = get(addr, "/healthz").await;
    assert_eq!(status, 200);
    assert!(body.contains("ok"), "{body}");

    let (status, body) = get(addr, "/").await;
    assert_eq!(status, 200);
    assert!(body.contains("h-card"), "{body}");
    assert!(body.contains("rel=\"me\""), "{body}");
    assert!(body.contains("h-entry"), "{body}");
    assert!(!body.contains("segredo"), "{body}");

    let (status, body) = get(addr, "/notes/ola").await;
    assert_eq!(status, 200);
    assert!(body.contains("e-content"), "{body}");
    assert!(body.contains("<strong>mundo</strong>"), "{body}");

    let (status, _) = get(addr, "/notes/segredo").await;
    assert_eq!(status, 404);
    let (status, _) = get(addr, "/notes/nao-existe").await;
    assert_eq!(status, 404);

    let (status, body) = get(addr, "/feed.xml").await;
    assert_eq!(status, 200);
    assert!(body.contains("application/atom+xml"), "{body}");
    assert!(body.contains("<feed"), "{body}");

    let (status, body) = get(addr, "/feed.json").await;
    assert_eq!(status, 200);
    assert!(body.contains("jsonfeed.org"), "{body}");
}
