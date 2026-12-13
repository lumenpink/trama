//! Round-trip de serialização do modelo e compatibilidade de leitura:
//! JSON gravado por versão anterior (campos ausentes) continua legível.

use trama_core::{
    EntryType, IncomingReactionCandidate, InteractionContext, MediaAttachment, MediaKind, Protocol,
    ReactionActor, ReactionType, SyndicationRecord, SyndicationStatus, UniversalEntry,
    UniversalReaction, Visibility,
};

fn entrada_completa() -> UniversalEntry {
    UniversalEntry {
        id: "019354a2-7c10-7b20-8f12-3456789abcde".to_string(),
        slug: "primeiro-post".to_string(),
        canonical_url: "https://lumen.pink/notes/primeiro-post".to_string(),
        entry_type: EntryType::Photo,
        visibility: Visibility::Public,
        published_at: "2026-12-13T12:00:00-03:00".to_string(),
        updated_at: Some("2026-12-13T12:30:00-03:00".to_string()),
        language: "pt-BR".to_string(),
        title: None,
        summary: Some("Tobias no sofá".to_string()),
        body_markdown: "Ele de novo.".to_string(),
        tags: vec!["gato".to_string()],
        wikilinks: vec!["tobias".to_string()],
        attachments: vec![MediaAttachment {
            kind: MediaKind::Image,
            url: "https://lumen.pink/media/abc.jpg".to_string(),
            mime_type: "image/jpeg".to_string(),
            alt_text: Some("Tobias dormindo no sofá".to_string()),
            width: Some(1200),
            height: Some(900),
            duration_secs: None,
            sha256: Some("abc".to_string()),
            blurhash: None,
        }],
        interaction: InteractionContext::default(),
        location: None,
        metadata: Default::default(),
        syndications: vec![SyndicationRecord {
            protocol: Protocol::ActivityPub,
            external_id: "https://lumen.pink/ap/objects/primeiro-post".to_string(),
            external_cid: None,
            public_url: None,
            status: SyndicationStatus::Published,
            synced_at: "2026-12-13T12:00:05-03:00".to_string(),
        }],
        extensions: [(
            "activity_pub".to_string(),
            serde_json::json!({"sensitive": false}),
        )]
        .into_iter()
        .collect(),
    }
}

#[test]
fn entrada_round_trip_json() {
    let entrada = entrada_completa();
    let json = serde_json::to_string(&entrada).unwrap();
    assert!(json.contains("\"entry_type\":\"photo\""));
    assert!(json.contains("\"protocol\":\"activity_pub\""));
    let volta: UniversalEntry = serde_json::from_str(&json).unwrap();
    assert_eq!(volta, entrada);
}

#[test]
fn entrada_minima_antiga_continua_legivel() {
    // JSON sem os campos que ganharam default: leitura não pode quebrar.
    let json = r#"{
        "id": "019354a2-7c10-7b20-8f12-3456789abcde",
        "slug": "nota",
        "canonical_url": "https://lumen.pink/notes/nota",
        "entry_type": "note",
        "published_at": "2026-12-13T12:00:00-03:00",
        "body_markdown": "oi"
    }"#;
    let entrada: UniversalEntry = serde_json::from_str(json).unwrap();
    assert_eq!(entrada.visibility, Visibility::Public);
    assert_eq!(entrada.language, "pt-BR");
    assert!(entrada.tags.is_empty());
    assert!(entrada.syndications.is_empty());
}

#[test]
fn reacao_e_candidato_round_trip_json() {
    let reacao = UniversalReaction {
        id: "019354a2-7c10-7b20-8f12-3456789abcdf".to_string(),
        entry_id: "019354a2-7c10-7b20-8f12-3456789abcde".to_string(),
        protocol: Protocol::ActivityPub,
        external_id: "https://mastodon.exemplo/users/maria/statuses/123".to_string(),
        reaction_type: ReactionType::Reply,
        actor: ReactionActor {
            native_id: Some("https://mastodon.exemplo/users/maria".to_string()),
            name: Some("Maria".to_string()),
            handle: Some("@maria@mastodon.exemplo".to_string()),
            profile_url: Some("https://mastodon.exemplo/@maria".to_string()),
            avatar_url: None,
        },
        content_html: Some("<p>Que lindo!</p>".to_string()),
        parent_reaction_id: None,
        created_at: "2026-12-13T12:05:00-03:00".to_string(),
        ingested_at: "2026-12-13T12:05:02-03:00".to_string(),
    };
    let volta: UniversalReaction =
        serde_json::from_str(&serde_json::to_string(&reacao).unwrap()).unwrap();
    assert_eq!(volta, reacao);

    let candidato = IncomingReactionCandidate {
        protocol: Protocol::IndieWeb,
        external_id: "https://blog.exemplo/resposta".to_string(),
        target_identifiers: vec!["https://lumen.pink/notes/primeiro-post".to_string()],
        parent_external_id: None,
        reaction_type: ReactionType::Like,
        actor: ReactionActor::default(),
        raw_content_html: None,
        created_at: "2026-12-13T12:06:00-03:00".to_string(),
        raw_payload: None,
    };
    let volta: IncomingReactionCandidate =
        serde_json::from_str(&serde_json::to_string(&candidato).unwrap()).unwrap();
    assert_eq!(volta, candidato);
}
