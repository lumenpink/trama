//! Testes do pipeline único de ingestão (SPEC-008): um teste por
//! estágio, paridade WM/AP passando pelo mesmo caminho, caixa
//! unificada e exclusividade do reply routing.

use trama_core::{
    EntryType, IncomingReactionCandidate, InteractionContext, Protocol, ReactionActor,
    ReactionType, SyndicationRecord, SyndicationStatus, UniversalEntry, Visibility,
};
use trama_reactions::{
    enqueue_reply, route_reply, unified_inbox, DiscardReason, InboxFilter, IngestOutcome,
    ReactionIngestor, ReplyEnqueue, ReplyRoute,
};
use trama_storage_sqlite::{ActorProfile, RemoteActor, SqliteStore};

const NOW: &str = "2026-12-13T15:00:00Z";
const CANONICAL: &str = "https://lumen.pink/notes/primeira-nota";
const AP_OBJECT: &str = "https://lumen.pink/ap/objects/e1";

fn entrada() -> UniversalEntry {
    UniversalEntry {
        id: "e1".to_string(),
        slug: "primeira-nota".to_string(),
        canonical_url: CANONICAL.to_string(),
        entry_type: EntryType::Note,
        visibility: Visibility::Public,
        published_at: "2026-12-13T12:00:00Z".to_string(),
        updated_at: None,
        language: "pt-BR".to_string(),
        title: None,
        summary: None,
        body_markdown: "olá, redes".to_string(),
        tags: vec![],
        wikilinks: vec![],
        attachments: vec![],
        interaction: InteractionContext::default(),
        location: None,
        metadata: Default::default(),
        author: None,
        content_warning: None,
        syndicated: vec![AP_OBJECT.to_string()],
        extensions: Default::default(),
    }
}

/// O registro de sindicação da fixture: mora na tabela do storage e é
/// gravado pela porta própria — não mais dentro da entrada (D2).
fn registro() -> SyndicationRecord {
    SyndicationRecord {
        protocol: Protocol::ActivityPub,
        external_id: AP_OBJECT.to_string(),
        external_cid: None,
        public_url: None,
        status: SyndicationStatus::Published,
        synced_at: "2026-12-13T12:01:00Z".to_string(),
    }
}

fn perfil() -> ActorProfile {
    ActorProfile {
        handle: "lumen".to_string(),
        display_name: Some("Lumen".to_string()),
        summary: None,
        avatar_url: None,
        base_url: "https://lumen.pink".to_string(),
        ap_actor_uri: Some("https://lumen.pink/ap/actor".to_string()),
        ap_public_key_pem: Some(
            "-----BEGIN PUBLIC KEY-----\nteste\n-----END PUBLIC KEY-----".to_string(),
        ),
        ap_key_id: Some("https://lumen.pink/ap/actor#main-key".to_string()),
        ap_key_algorithm: Some("rsa_sha256".to_string()),
        extensions: serde_json::json!({}),
        updated_at: NOW.to_string(),
    }
}

fn banco() -> SqliteStore {
    let store = SqliteStore::open_in_memory().unwrap();
    store.save_entry(&entrada()).unwrap();
    store.record_syndication("e1", &registro()).unwrap();
    store.save_actor_profile(&perfil()).unwrap();
    store
}

fn ator_maria() -> ReactionActor {
    ReactionActor {
        native_id: Some("https://mastodon.exemplo/users/maria".to_string()),
        name: Some("Maria".to_string()),
        handle: Some("@maria@mastodon.exemplo".to_string()),
        profile_url: Some("https://mastodon.exemplo/@maria".to_string()),
        avatar_url: None,
    }
}

fn candidato_ap(external_id: &str, alvo: &str) -> IncomingReactionCandidate {
    IncomingReactionCandidate {
        protocol: Protocol::ActivityPub,
        external_id: external_id.to_string(),
        target_identifiers: vec![alvo.to_string()],
        parent_external_id: None,
        reaction_type: ReactionType::Reply,
        actor: ator_maria(),
        raw_content_html: Some("<p>concordo!</p>".to_string()),
        created_at: "2026-12-13T14:00:00Z".to_string(),
        raw_payload: Some("{}".to_string()),
    }
}

fn candidato_wm(source: &str) -> IncomingReactionCandidate {
    IncomingReactionCandidate {
        protocol: Protocol::IndieWeb,
        external_id: source.to_string(),
        target_identifiers: vec![CANONICAL.to_string()],
        parent_external_id: None,
        reaction_type: ReactionType::Like,
        actor: ReactionActor {
            native_id: None,
            name: Some("João".to_string()),
            handle: None,
            profile_url: Some("https://blog.exemplo/sobre".to_string()),
            avatar_url: None,
        },
        raw_content_html: None,
        created_at: "2026-12-13T14:05:00Z".to_string(),
        raw_payload: None,
    }
}

// ---- Estágios ------------------------------------------------------------

#[test]
fn grava_resolvendo_alvo_pela_url_canonica_e_pela_sindicacao() {
    let store = banco();
    let ingestor = ReactionIngestor::new(&store);

    let via_canonica = ingestor
        .ingest(
            &candidato_ap("https://mastodon.exemplo/objects/1", CANONICAL),
            NOW,
        )
        .unwrap();
    assert!(matches!(via_canonica, IngestOutcome::Stored { .. }));

    // Alvo é o URI AP do post: resolve pelo índice de sindicações.
    let via_sindicacao = ingestor
        .ingest(
            &candidato_ap("https://mastodon.exemplo/objects/2", AP_OBJECT),
            NOW,
        )
        .unwrap();
    assert!(matches!(via_sindicacao, IngestOutcome::Stored { .. }));

    assert_eq!(store.reactions_for_entry("e1").unwrap().len(), 2);
}

#[test]
fn bloqueado_nao_entra_e_bloqueio_posterior_remove() {
    let store = banco();
    let ingestor = ReactionIngestor::new(&store);

    // Entra antes do bloqueio.
    let candidato = candidato_ap("https://mastodon.exemplo/objects/1", CANONICAL);
    assert!(matches!(
        ingestor.ingest(&candidato, NOW).unwrap(),
        IngestOutcome::Stored { .. }
    ));

    // Bloqueia o ator: a próxima ingestão dele é descartada e a reação
    // viva some (tombstone).
    store
        .block("actor", "https://mastodon.exemplo/users/maria", None, NOW)
        .unwrap();
    let mut repetida = candidato_ap("https://mastodon.exemplo/objects/2", CANONICAL);
    repetida.external_id = "https://mastodon.exemplo/objects/1".to_string();
    assert_eq!(
        ingestor.ingest(&repetida, NOW).unwrap(),
        IngestOutcome::Discarded(DiscardReason::Blocked)
    );
    assert!(store.reactions_for_entry("e1").unwrap().is_empty());

    // Domínio bloqueado barra ator novo do mesmo host.
    let mut do_dominio = candidato_ap("https://spam.exemplo/objects/9", CANONICAL);
    do_dominio.actor.native_id = Some("https://spam.exemplo/users/bot".to_string());
    store.block("domain", "spam.exemplo", None, NOW).unwrap();
    assert_eq!(
        ingestor.ingest(&do_dominio, NOW).unwrap(),
        IngestOutcome::Discarded(DiscardReason::Blocked)
    );

    // Auditoria registrou os motivos.
    let auditoria = store
        .ingest_audit_for(Protocol::ActivityPub, "https://mastodon.exemplo/objects/1")
        .unwrap();
    assert!(auditoria
        .iter()
        .any(|linha| linha.outcome == "discarded" && linha.reason.as_deref() == Some("blocked")));
}

#[test]
fn alvo_inexistente_descarta_sem_erro_e_sem_lixo() {
    let store = banco();
    let ingestor = ReactionIngestor::new(&store);
    let candidato = candidato_ap(
        "https://mastodon.exemplo/objects/x",
        "https://outra.casa/notes/nao-e-nosso",
    );
    assert_eq!(
        ingestor.ingest(&candidato, NOW).unwrap(),
        IngestOutcome::Discarded(DiscardReason::TargetNotFound)
    );
    assert!(store.reactions_for_entry("e1").unwrap().is_empty());
    let auditoria = store
        .ingest_audit_for(Protocol::ActivityPub, "https://mastodon.exemplo/objects/x")
        .unwrap();
    assert_eq!(auditoria.len(), 1);
    assert_eq!(auditoria[0].reason.as_deref(), Some("target_not_found"));
}

#[test]
fn eco_da_propria_casa_descarta() {
    let store = banco();
    let ingestor = ReactionIngestor::new(&store);

    // Ator é a própria operadora.
    let mut da_casa = candidato_ap("https://mastodon.exemplo/objects/eco", CANONICAL);
    da_casa.actor.native_id = Some("https://lumen.pink/ap/actor".to_string());
    assert_eq!(
        ingestor.ingest(&da_casa, NOW).unwrap(),
        IngestOutcome::Discarded(DiscardReason::SelfEcho)
    );

    // O candidato É o nosso post sindicado voltando por ponte:
    // external_id é a sindicação AP da própria entrada.
    let ponte = candidato_ap(AP_OBJECT, CANONICAL);
    assert_eq!(
        ingestor.ingest(&ponte, NOW).unwrap(),
        IngestOutcome::Discarded(DiscardReason::SelfEcho)
    );
    assert!(store.reactions_for_entry("e1").unwrap().is_empty());
}

#[test]
fn duplicada_atualiza_preservando_id() {
    let store = banco();
    let ingestor = ReactionIngestor::new(&store);
    let candidato = candidato_ap("https://mastodon.exemplo/objects/1", CANONICAL);
    let IngestOutcome::Stored { reaction_id } = ingestor.ingest(&candidato, NOW).unwrap() else {
        panic!("primeira ingestão devia gravar");
    };

    let mut edicao = candidato.clone();
    edicao.raw_content_html = Some("<p>concordo muito!</p>".to_string());
    let IngestOutcome::Updated {
        reaction_id: mesmo_id,
    } = ingestor.ingest(&edicao, NOW).unwrap()
    else {
        panic!("segunda ingestão devia atualizar");
    };
    assert_eq!(mesmo_id, reaction_id);
    let reacoes = store.reactions_for_entry("e1").unwrap();
    assert_eq!(reacoes.len(), 1);
    assert_eq!(
        reacoes[0].content_html.as_deref(),
        Some("<p>concordo muito!</p>")
    );
}

#[test]
fn tombstone_nao_ressuscita() {
    let store = banco();
    let ingestor = ReactionIngestor::new(&store);
    let candidato = candidato_ap("https://mastodon.exemplo/objects/1", CANONICAL);
    assert!(matches!(
        ingestor.ingest(&candidato, NOW).unwrap(),
        IngestOutcome::Stored { .. }
    ));
    assert!(ingestor
        .tombstone(Protocol::ActivityPub, &candidato.external_id, NOW)
        .unwrap());
    assert!(store.reactions_for_entry("e1").unwrap().is_empty());

    assert_eq!(
        ingestor.ingest(&candidato, NOW).unwrap(),
        IngestOutcome::Discarded(DiscardReason::Tombstoned)
    );
    assert!(store.reactions_for_entry("e1").unwrap().is_empty());
}

#[test]
fn resposta_aninhada_herda_entrada_e_ganha_mae() {
    let store = banco();
    let ingestor = ReactionIngestor::new(&store);
    let mae = candidato_ap("https://mastodon.exemplo/objects/mae", CANONICAL);
    let IngestOutcome::Stored {
        reaction_id: id_mae,
    } = ingestor.ingest(&mae, NOW).unwrap()
    else {
        panic!("mãe devia gravar");
    };

    // A filha aponta para a mãe, não para o post.
    let filha = candidato_ap(
        "https://mastodon.exemplo/objects/filha",
        "https://mastodon.exemplo/objects/mae",
    );
    assert!(matches!(
        ingestor.ingest(&filha, NOW).unwrap(),
        IngestOutcome::Stored { .. }
    ));
    let reacoes = store.reactions_for_entry("e1").unwrap();
    assert_eq!(reacoes.len(), 2);
    let filha_gravada = reacoes
        .iter()
        .find(|reacao| reacao.external_id.ends_with("filha"))
        .unwrap();
    assert_eq!(
        filha_gravada.parent_reaction_id.as_deref(),
        Some(id_mae.as_str())
    );
}

#[test]
fn conteudo_passa_pela_allowlist() {
    let store = banco();
    let ingestor = ReactionIngestor::new(&store);
    let mut candidato = candidato_ap("https://mastodon.exemplo/objects/1", CANONICAL);
    candidato.raw_content_html = Some("<p>oi</p><script>alert(1)</script>".to_string());
    ingestor.ingest(&candidato, NOW).unwrap();
    let reacoes = store.reactions_for_entry("e1").unwrap();
    let conteudo = reacoes[0].content_html.as_deref().unwrap();
    assert!(conteudo.contains("<p>oi</p>"));
    assert!(!conteudo.contains("script"));
}

// ---- Paridade WM/AP e caixa unificada ------------------------------------

#[test]
fn paridade_wm_e_ap_pelo_mesmo_pipeline() {
    let store = banco();
    let ingestor = ReactionIngestor::new(&store);

    let wm = candidato_wm("https://blog.exemplo/post-resposta");
    let ap = candidato_ap("https://mastodon.exemplo/objects/1", CANONICAL);
    assert!(matches!(
        ingestor.ingest(&wm, NOW).unwrap(),
        IngestOutcome::Stored { .. }
    ));
    assert!(matches!(
        ingestor.ingest(&ap, NOW).unwrap(),
        IngestOutcome::Stored { .. }
    ));
    // Reingerir os dois não duplica nenhum.
    assert!(matches!(
        ingestor.ingest(&wm, NOW).unwrap(),
        IngestOutcome::Updated { .. }
    ));
    assert!(matches!(
        ingestor.ingest(&ap, NOW).unwrap(),
        IngestOutcome::Updated { .. }
    ));

    let caixa = unified_inbox(&store, "e1", InboxFilter::default()).unwrap();
    assert_eq!(caixa.total_live, 2);
    assert_eq!(
        caixa
            .counts_by_protocol
            .iter()
            .find(|(p, _)| *p == Protocol::IndieWeb)
            .map(|(_, n)| *n),
        Some(1)
    );
    assert_eq!(
        caixa
            .counts_by_protocol
            .iter()
            .find(|(p, _)| *p == Protocol::ActivityPub)
            .map(|(_, n)| *n),
        Some(1)
    );
    assert_eq!(
        caixa
            .counts_by_type
            .iter()
            .find(|(t, _)| *t == ReactionType::Like)
            .map(|(_, n)| *n),
        Some(1)
    );
    assert_eq!(
        caixa
            .counts_by_type
            .iter()
            .find(|(t, _)| *t == ReactionType::Reply)
            .map(|(_, n)| *n),
        Some(1)
    );
    // Ordem de conversa: o like (14:05) depois da resposta (14:00)? Não:
    // created_at manda — resposta 14:00 primeiro, like 14:05 depois.
    assert_eq!(caixa.reactions[0].reaction.protocol, Protocol::ActivityPub);
    assert_eq!(caixa.reactions[1].reaction.protocol, Protocol::IndieWeb);
}

#[test]
fn caixa_unificada_filtra_protocolo_e_mostra_tombstone() {
    let store = banco();
    let ingestor = ReactionIngestor::new(&store);
    ingestor
        .ingest(&candidato_wm("https://blog.exemplo/a"), NOW)
        .unwrap();
    ingestor
        .ingest(
            &candidato_ap("https://mastodon.exemplo/objects/1", CANONICAL),
            NOW,
        )
        .unwrap();
    ingestor
        .tombstone(
            Protocol::ActivityPub,
            "https://mastodon.exemplo/objects/1",
            NOW,
        )
        .unwrap();

    // Sem tombstone e sem filtro: só a viva.
    let caixa = unified_inbox(&store, "e1", InboxFilter::default()).unwrap();
    assert_eq!(caixa.reactions.len(), 1);
    assert_eq!(caixa.total_live, 1);

    // Com tombstone: as duas, a AP marcada.
    let caixa = unified_inbox(
        &store,
        "e1",
        InboxFilter {
            protocol: None,
            include_tombstoned: true,
        },
    )
    .unwrap();
    assert_eq!(caixa.reactions.len(), 2);
    assert_eq!(caixa.total_live, 1);
    let ap = caixa
        .reactions
        .iter()
        .find(|item| item.reaction.protocol == Protocol::ActivityPub)
        .unwrap();
    assert!(ap.tombstoned);

    // Filtro por protocolo: só IndieWeb.
    let caixa = unified_inbox(
        &store,
        "e1",
        InboxFilter {
            protocol: Some(Protocol::IndieWeb),
            include_tombstoned: true,
        },
    )
    .unwrap();
    assert_eq!(caixa.reactions.len(), 1);
    assert_eq!(caixa.reactions[0].reaction.protocol, Protocol::IndieWeb);
}

// ---- Reply routing --------------------------------------------------------

fn entrada_resposta(alvo: &str) -> UniversalEntry {
    let mut entry = entrada();
    entry.id = "e2".to_string();
    entry.slug = "resposta".to_string();
    entry.canonical_url = "https://lumen.pink/notes/resposta".to_string();
    entry.entry_type = EntryType::Reply;
    entry.interaction.in_reply_to = vec![alvo.to_string()];
    entry.syndicated = vec![];
    entry
}

fn itens_da_fila(store: &SqliteStore) -> Vec<trama_storage_sqlite::QueueItem> {
    store
        .claim_due(NOW, "2026-12-13T16:00:00Z", "teste", 50)
        .unwrap()
}

#[test]
fn rota_pura_aponta_so_para_a_rede_de_origem() {
    let store = banco();
    let ingestor = ReactionIngestor::new(&store);
    ingestor
        .ingest(&candidato_wm("https://blog.exemplo/a"), NOW)
        .unwrap();
    ingestor
        .ingest(
            &candidato_ap("https://mastodon.exemplo/objects/1", CANONICAL),
            NOW,
        )
        .unwrap();
    let reacoes = store.reactions_for_entry("e1").unwrap();
    let wm = reacoes
        .iter()
        .find(|reacao| reacao.protocol == Protocol::IndieWeb)
        .unwrap();
    let ap = reacoes
        .iter()
        .find(|reacao| reacao.protocol == Protocol::ActivityPub)
        .unwrap();
    assert_eq!(
        route_reply(wm, None),
        ReplyRoute::Webmention {
            target_url: "https://blog.exemplo/a".to_string()
        }
    );
    assert_eq!(
        route_reply(ap, Some("https://mastodon.exemplo/users/maria/inbox")),
        ReplyRoute::ActivityPub {
            actor_uri: "https://mastodon.exemplo/users/maria".to_string(),
            inbox_url: Some("https://mastodon.exemplo/users/maria/inbox".to_string()),
        }
    );
}

#[test]
fn responder_ap_enfileira_so_activitypub() {
    let store = banco();
    store
        .upsert_remote_actor(&RemoteActor {
            actor_uri: "https://mastodon.exemplo/users/maria".to_string(),
            inbox_url: "https://mastodon.exemplo/users/maria/inbox".to_string(),
            shared_inbox_url: Some("https://mastodon.exemplo/inbox".to_string()),
            public_key_pem: "-----BEGIN PUBLIC KEY-----\nteste\n-----END PUBLIC KEY-----"
                .to_string(),
            public_key_id: None,
            name: Some("Maria".to_string()),
            handle: Some("@maria@mastodon.exemplo".to_string()),
            profile_url: None,
            avatar_url: None,
            fetched_at: NOW.to_string(),
            updated_at: NOW.to_string(),
        })
        .unwrap();
    let ingestor = ReactionIngestor::new(&store);
    ingestor
        .ingest(
            &candidato_ap("https://mastodon.exemplo/objects/1", CANONICAL),
            NOW,
        )
        .unwrap();
    let reacao = store.reactions_for_entry("e1").unwrap().remove(0);
    let resposta = entrada_resposta("https://mastodon.exemplo/objects/1");
    store.save_entry(&resposta).unwrap();

    let ReplyEnqueue::ActivityPub { inbox_url, .. } =
        enqueue_reply(&store, &reacao, &resposta, NOW).unwrap()
    else {
        panic!("resposta AP devia enfileirar entrega AP");
    };
    assert_eq!(inbox_url, "https://mastodon.exemplo/users/maria/inbox");

    let itens = itens_da_fila(&store);
    assert_eq!(itens.len(), 1, "um item só: nada de webmention cruzado");
    assert_eq!(itens[0].protocol, Protocol::ActivityPub);
    assert!(itens[0]
        .destination
        .starts_with("ap:https://mastodon.exemplo/users/maria/inbox#"));
    let payload: serde_json::Value = serde_json::from_str(&itens[0].payload_json).unwrap();
    assert_eq!(payload["type"], "Create");
}

#[test]
fn responder_wm_enfileira_so_webmention() {
    let store = banco();
    let ingestor = ReactionIngestor::new(&store);
    ingestor
        .ingest(&candidato_wm("https://blog.exemplo/a"), NOW)
        .unwrap();
    let reacao = store.reactions_for_entry("e1").unwrap().remove(0);
    let resposta = entrada_resposta("https://blog.exemplo/a");
    store.save_entry(&resposta).unwrap();

    let ReplyEnqueue::Webmention { target_url, .. } =
        enqueue_reply(&store, &reacao, &resposta, NOW).unwrap()
    else {
        panic!("resposta WM devia enfileirar webmention");
    };
    assert_eq!(target_url, "https://blog.exemplo/a");

    let itens = itens_da_fila(&store);
    assert_eq!(itens.len(), 1, "um item só: nada de entrega AP cruzada");
    assert_eq!(itens[0].protocol, Protocol::IndieWeb);
    assert_eq!(
        itens[0].destination,
        "webmention-out:https://blog.exemplo/a"
    );
    let payload: serde_json::Value = serde_json::from_str(&itens[0].payload_json).unwrap();
    assert_eq!(payload["kind"], "outbound");
    assert_eq!(payload["target"], "https://blog.exemplo/a");
}

// ---- Silenciar domínio (ticket #13, SPEC-011) ------------------------------

#[test]
fn dominio_silenciado_some_da_caixa_sem_apagar_e_volta_ao_dessilenciar() {
    let store = banco();
    let ingestor = ReactionIngestor::new(&store);
    // Maria (mastodon.exemplo, AP) e João (blog.exemplo, WM) reagem.
    ingestor
        .ingest(
            &candidato_ap("https://mastodon.exemplo/objects/1", CANONICAL),
            NOW,
        )
        .unwrap();
    ingestor
        .ingest(&candidato_wm("https://blog.exemplo/post/1"), NOW)
        .unwrap();
    let caixa = unified_inbox(&store, "e1", InboxFilter::default()).unwrap();
    assert_eq!(caixa.total_live, 2);

    // Silencia o domínio da Maria: some da caixa e dos contadores,
    // mas continua gravada e viva no storage.
    store
        .silence_domain("mastodon.exemplo", Some("ruído"), NOW)
        .unwrap();
    let caixa = unified_inbox(&store, "e1", InboxFilter::default()).unwrap();
    assert_eq!(caixa.total_live, 1);
    assert_eq!(caixa.reactions.len(), 1);
    assert_eq!(
        caixa.reactions[0].reaction.protocol,
        Protocol::IndieWeb,
        "só a reação do domínio não silenciado fica visível"
    );
    assert_eq!(
        store.reactions_for_entry("e1").unwrap().len(),
        2,
        "silenciar não apaga nem tombstoneia"
    );

    // Dessilenciar devolve a visão exatamente como estava.
    store.unsilence_domain("mastodon.exemplo").unwrap();
    let caixa = unified_inbox(&store, "e1", InboxFilter::default()).unwrap();
    assert_eq!(caixa.total_live, 2);
}

#[test]
fn bloquear_ator_no_storage_barra_ingestao_futura_pelo_pipeline() {
    let store = banco();
    // A cliente bloqueia (storage) e o pipeline (#10) obedece: é a
    // mesma blocklist, sem regra duplicada.
    store
        .block(
            "actor",
            "https://mastodon.exemplo/users/maria",
            Some("spam"),
            NOW,
        )
        .unwrap();
    let outcome = ReactionIngestor::new(&store)
        .ingest(
            &candidato_ap("https://mastodon.exemplo/objects/9", CANONICAL),
            NOW,
        )
        .unwrap();
    assert_eq!(outcome, IngestOutcome::Discarded(DiscardReason::Blocked));
    assert!(store.reactions_for_entry("e1").unwrap().is_empty());
}
