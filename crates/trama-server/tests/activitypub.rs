//! Rotas ActivityPub de leitura: WebFinger, actor, outbox paginada,
//! coleções só-contagem, NodeInfo e negotiation na URL canônica.
//! O teste de chave gera identidade de verdade pelo setup (#5) e confere
//! que o actor servido carrega exatamente aquela chave pública.

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use trama_core::{EntryType, InteractionContext, UniversalEntry, Visibility};
use trama_server::router;
use trama_storage_sqlite::{ActorProfile, ApFollower, SqliteStore};

fn entry(slug: &str, entry_type: EntryType, visibility: Visibility, day: u32) -> UniversalEntry {
    let collection = match entry_type {
        EntryType::Bookmark => "bookmarks",
        EntryType::Like => "likes",
        _ => "notes",
    };
    let mut interaction = InteractionContext::default();
    if entry_type == EntryType::Bookmark {
        interaction.bookmark_of = vec!["https://example.org/artigo".into()];
    }
    UniversalEntry {
        id: format!("id-{slug}"),
        slug: slug.into(),
        canonical_url: format!("https://lumen.pink/{collection}/{slug}"),
        entry_type,
        visibility,
        published_at: format!("2026-12-{day:02}T12:00:00Z"),
        updated_at: None,
        language: "pt-BR".into(),
        title: None,
        summary: None,
        body_markdown: "Olá, **fediverso**.".into(),
        tags: vec![],
        wikilinks: vec![],
        attachments: vec![],
        interaction,
        location: None,
        metadata: Default::default(),
        author: None,
        content_warning: None,
        syndicated: vec![],
        extensions: Default::default(),
    }
}

async fn get(addr: std::net::SocketAddr, path: &str, accept: &str) -> (u16, String) {
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    stream
        .write_all(
            format!("GET {path} HTTP/1.0\r\nHost: localhost\r\nAccept: {accept}\r\n\r\n")
                .as_bytes(),
        )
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

fn body_json(raw: &str) -> serde_json::Value {
    let body = raw.split("\r\n\r\n").nth(1).unwrap_or("");
    serde_json::from_str(body).unwrap_or_else(|_| panic!("corpo não é JSON: {raw}"))
}

async fn serve(store: SqliteStore) -> std::net::SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, router(store)).await.unwrap();
    });
    addr
}

#[tokio::test]
async fn rotas_ap_leitura_negotiation_e_outbox() {
    let store = SqliteStore::open_in_memory().unwrap();
    store
        .save_actor_profile(&ActorProfile {
            handle: "lumen".into(),
            display_name: Some("Lumen".into()),
            summary: None,
            avatar_url: None,
            base_url: "https://lumen.pink".into(),
            ap_actor_uri: Some("https://lumen.pink/ap/actor".into()),
            ap_public_key_pem: Some(
                "-----BEGIN PUBLIC KEY-----\nFAKE\n-----END PUBLIC KEY-----\n".into(),
            ),
            ap_key_id: Some("https://lumen.pink/ap/actor#main-key".into()),
            ap_key_algorithm: Some("rsa_sha256".into()),
            extensions: serde_json::json!({"rel_me": ["https://bsky.app/profile/lumen.pink"]}),
            updated_at: "2026-12-13T12:00:00Z".into(),
        })
        .unwrap();
    // 25 públicas (2 páginas de outbox) + unlisted + privadas que não vazam.
    for i in 1..=25u32 {
        store
            .save_entry(&entry(
                &format!("post-{i:02}"),
                EntryType::Note,
                Visibility::Public,
                (i % 28) + 1,
            ))
            .unwrap();
    }
    store
        .save_entry(&entry(
            "discreto",
            EntryType::Note,
            Visibility::Unlisted,
            13,
        ))
        .unwrap();
    store
        .save_entry(&entry("segredo", EntryType::Note, Visibility::Private, 13))
        .unwrap();
    store
        .save_entry(&entry(
            "so-seguidoras",
            EntryType::Note,
            Visibility::FederatedOnly,
            13,
        ))
        .unwrap();
    store
        .save_entry(&entry(
            "guardado",
            EntryType::Bookmark,
            Visibility::Public,
            13,
        ))
        .unwrap();
    for (uri, state) in [
        ("https://social.example/users/a", "accepted"),
        ("https://social.example/users/b", "accepted"),
        ("https://social.example/users/c", "pending"),
    ] {
        store
            .upsert_follower(&ApFollower {
                actor_uri: uri.into(),
                inbox_url: format!("{uri}/inbox"),
                shared_inbox_url: None,
                state: state.into(),
                followed_at: "2026-12-13T12:00:00Z".into(),
                updated_at: "2026-12-13T12:00:00Z".into(),
            })
            .unwrap();
    }
    let addr = serve(store).await;
    let ap = "application/activity+json";

    // WebFinger certo, errado e sem parâmetro.
    let (status, raw) = get(
        addr,
        "/.well-known/webfinger?resource=acct:lumen@lumen.pink",
        ap,
    )
    .await;
    assert_eq!(status, 200);
    assert!(raw.contains("application/jrd+json"), "{raw}");
    let doc = body_json(&raw);
    assert_eq!(doc["subject"], "acct:lumen@lumen.pink");
    assert_eq!(doc["links"][0]["href"], "https://lumen.pink/ap/actor");
    let (status, _) = get(
        addr,
        "/.well-known/webfinger?resource=acct:outra@lumen.pink",
        ap,
    )
    .await;
    assert_eq!(status, 404);
    let (status, _) = get(addr, "/.well-known/webfinger", ap).await;
    assert_eq!(status, 400);

    // Actor: JSON-LD para o Fediverso, redirect para navegador.
    let (status, raw) = get(addr, "/ap/actor", ap).await;
    assert_eq!(status, 200);
    assert!(raw.contains("application/activity+json"), "{raw}");
    let doc = body_json(&raw);
    assert_eq!(doc["type"], "Person");
    assert_eq!(doc["preferredUsername"], "lumen");
    assert!(doc["publicKey"]["publicKeyPem"]
        .as_str()
        .unwrap()
        .contains("BEGIN PUBLIC KEY"));
    let (status, raw) = get(addr, "/ap/actor", "text/html").await;
    assert_eq!(status, 307);
    assert!(raw.to_lowercase().contains("location: /"), "{raw}");

    // Outbox: total só public+unlisted sem bookmark (26), paginada.
    let (status, raw) = get(addr, "/ap/outbox", ap).await;
    assert_eq!(status, 200);
    let doc = body_json(&raw);
    assert_eq!(doc["totalItems"], 26);
    assert!(doc["first"].as_str().unwrap().ends_with("?page=1"));

    let (status, raw) = get(addr, "/ap/outbox?page=1", ap).await;
    assert_eq!(status, 200);
    let doc = body_json(&raw);
    assert_eq!(doc["orderedItems"].as_array().unwrap().len(), 20);
    assert_eq!(doc["orderedItems"][0]["type"], "Create");
    assert!(doc["next"].as_str().unwrap().ends_with("?page=2"));

    let (status, raw) = get(addr, "/ap/outbox?page=last", ap).await;
    assert_eq!(status, 200);
    let doc = body_json(&raw);
    assert_eq!(doc["orderedItems"].as_array().unwrap().len(), 6);
    let serialized = doc.to_string();
    assert!(!serialized.contains("segredo"), "{serialized}");
    assert!(!serialized.contains("so-seguidoras"), "{serialized}");
    assert!(!serialized.contains("guardado"), "{serialized}");

    let (status, _) = get(addr, "/ap/outbox?page=99", ap).await;
    assert_eq!(status, 404);
    let (status, _) = get(addr, "/ap/outbox?page=abc", ap).await;
    assert_eq!(status, 400);

    // Seguidoras: só contagem das aceitas, lista nunca exposta.
    let (status, raw) = get(addr, "/ap/followers", ap).await;
    assert_eq!(status, 200);
    let doc = body_json(&raw);
    assert_eq!(doc["totalItems"], 2);
    assert_eq!(doc["orderedItems"].as_array().unwrap().len(), 0);
    assert!(!raw.contains("social.example"), "{raw}");
    let (status, raw) = get(addr, "/ap/following", ap).await;
    assert_eq!(status, 200);
    assert_eq!(body_json(&raw)["totalItems"], 0);

    // Negotiation na URL canônica.
    let (status, raw) = get(addr, "/notes/post-01", ap).await;
    assert_eq!(status, 200);
    let doc = body_json(&raw);
    assert_eq!(doc["type"], "Note");
    assert_eq!(doc["id"], "https://lumen.pink/notes/post-01");
    let (status, raw) = get(
        addr,
        "/notes/post-01",
        "application/ld+json; profile=\"https://www.w3.org/ns/activitystreams\"",
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(body_json(&raw)["type"], "Note");
    let (status, raw) = get(addr, "/notes/post-01", "text/html").await;
    assert_eq!(status, 200);
    assert!(raw.contains("h-entry"), "{raw}");

    // Private, federated_only e bookmark: AP recebe o mesmo 404.
    for path in [
        "/notes/segredo",
        "/notes/so-seguidoras",
        "/bookmarks/guardado",
    ] {
        let (status, _) = get(addr, path, ap).await;
        assert_eq!(status, 404, "{path}");
    }
    // Unlisted é servível por link direto, nos dois vocabulários.
    let (status, raw) = get(addr, "/notes/discreto", ap).await;
    assert_eq!(status, 200);
    assert_eq!(body_json(&raw)["type"], "Note");

    // NodeInfo.
    let (status, raw) = get(addr, "/.well-known/nodeinfo", "application/json").await;
    assert_eq!(status, 200);
    assert!(body_json(&raw)["links"][0]["href"]
        .as_str()
        .unwrap()
        .ends_with("/nodeinfo/2.1"));
    let (status, raw) = get(addr, "/nodeinfo/2.1", "application/json").await;
    assert_eq!(status, 200);
    let doc = body_json(&raw);
    assert_eq!(doc["software"]["name"], "trama");
    assert_eq!(doc["openRegistrations"], false);
    assert_eq!(doc["usage"]["users"]["total"], 1);
}

#[tokio::test]
async fn actor_servido_carrega_a_chave_da_identidade_gerada() {
    let dir = std::env::temp_dir().join(format!("trama-ap-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let store = SqliteStore::open(dir.join("trama.db")).unwrap();
    let outcome = trama_identity::setup(
        &store,
        &dir.join("secrets"),
        &trama_identity::IdentitySetup {
            handle: "lumen".into(),
            display_name: Some("Lumen".into()),
            summary: None,
            base_url: "https://lumen.pink".into(),
        },
        None,
        "2026-12-13T12:00:00Z",
    )
    .unwrap();
    let profile = outcome.profile;
    let addr = serve(store).await;

    let (status, raw) = get(addr, "/ap/actor", "application/activity+json").await;
    assert_eq!(status, 200);
    let doc = body_json(&raw);
    assert_eq!(
        doc["publicKey"]["publicKeyPem"],
        profile.ap_public_key_pem.unwrap()
    );
    assert_eq!(doc["publicKey"]["id"], profile.ap_key_id.unwrap());
    assert_eq!(doc["id"], profile.ap_actor_uri.unwrap());

    let _ = std::fs::remove_dir_all(&dir);
}
