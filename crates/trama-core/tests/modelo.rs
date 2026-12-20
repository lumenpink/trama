//! Round-trip de serialização do modelo e compatibilidade de leitura:
//! JSON gravado por versão anterior (campos ausentes) continua legível.
//!
//! Desde o #71 o modelo vem do crate Tekó (pin exato no manifesto); esta
//! suíte é a do **consumidor**: prova que a versão fixada respeita o
//! contrato (`teko::contract`), que os tipos re-exportados pelo
//! `trama-core` serializam como sempre, e que o que ficou na casa
//! (`SyndicationRecord`, `RESERVED_SLUGS`) se comporta como a SPEC-026
//! manda.

use trama_core::{
    Author, CoreError, EntryType, EntryValidator, IncomingReactionCandidate, InteractionContext,
    MediaAttachment, MediaKind, Protocol, ReactionActor, ReactionType, SyndicationRecord,
    SyndicationStatus, UniversalEntry, UniversalReaction, Visibility, RESERVED_SLUGS,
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
        author: Some(Author {
            name: Some("Lumen".to_string()),
            url: Some("https://lumen.pink".to_string()),
            photo: None,
        }),
        content_warning: None,
        syndicated: vec!["https://lumen.pink/ap/objects/primeiro-post".to_string()],
        extensions: [(
            "activity_pub".to_string(),
            serde_json::json!({"sensitive": false}),
        )]
        .into_iter()
        .collect(),
    }
}

#[test]
fn contrato_do_teko_respeitado_na_versao_fixada() {
    // O pin é exato: a versão consumida é a publicada (teko#5).
    assert_eq!(teko::VERSION, "0.1.0-dev.1");
    teko::contract::check().expect("a versão fixada respeita o contrato do Tekó");
}

#[test]
fn validador_recebe_os_slugs_reservados_do_servidor() {
    // D3: a lista é do servidor e vai como parâmetro. Com ela, o slug de
    // rota cai; sem ela, o mesmo slug é problema de quem serve, não do
    // modelo.
    let mut entrada = entrada_completa();
    entrada.slug = "admin".to_string();
    assert!(matches!(
        EntryValidator::validate(&entrada, RESERVED_SLUGS),
        Err(CoreError::InvalidSlug { .. })
    ));
    assert!(EntryValidator::validate(&entrada, &[]).is_ok());

    let valida = entrada_completa();
    assert!(EntryValidator::validate(&valida, RESERVED_SLUGS).is_ok());
}

#[test]
fn entrada_completa_round_trip_json() {
    let entrada = entrada_completa();
    let json = serde_json::to_string(&entrada).unwrap();
    assert!(json.contains("\"entry_type\":\"photo\""));
    assert!(json.contains("\"syndicated\":[\"https://lumen.pink/ap/objects/primeiro-post\"]"));
    // O registro de sindicação NÃO mora mais na entrada (D2).
    assert!(!json.contains("\"syndications\""));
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
    assert!(entrada.syndicated.is_empty());
    assert!(entrada.author.is_none());
    assert!(entrada.content_warning.is_none());
}

#[test]
fn payload_gravado_com_syndications_continua_legivel() {
    // Payloads gravados pelo Trama antes do #71 trazem o campo
    // `syndications` embutido. A leitura nova o ignora: os registros
    // moram na tabela própria e o `syndicated` é derivado deles.
    let json = r#"{
        "id": "019354a2-7c10-7b20-8f12-3456789abcde",
        "slug": "nota",
        "canonical_url": "https://lumen.pink/notes/nota",
        "entry_type": "note",
        "published_at": "2026-12-13T12:00:00-03:00",
        "body_markdown": "oi",
        "syndications": [{
            "protocol": "activity_pub",
            "external_id": "https://lumen.pink/ap/objects/nota",
            "external_cid": null,
            "public_url": null,
            "status": "published",
            "synced_at": "2026-12-13T12:00:05-03:00"
        }]
    }"#;
    let entrada: UniversalEntry = serde_json::from_str(json).unwrap();
    assert_eq!(entrada.slug, "nota");
    assert!(entrada.syndicated.is_empty());
}

#[test]
fn registro_de_sindicacao_round_trip_json() {
    // O registro é tipo do servidor (D2) e segue definido no trama-core.
    let registro = SyndicationRecord {
        protocol: Protocol::ActivityPub,
        external_id: "https://lumen.pink/ap/objects/primeiro-post".to_string(),
        external_cid: None,
        public_url: None,
        status: SyndicationStatus::Published,
        synced_at: "2026-12-13T12:00:05-03:00".to_string(),
    };
    let json = serde_json::to_string(&registro).unwrap();
    assert!(json.contains("\"protocol\":\"activity_pub\""));
    let volta: SyndicationRecord = serde_json::from_str(&json).unwrap();
    assert_eq!(volta, registro);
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
