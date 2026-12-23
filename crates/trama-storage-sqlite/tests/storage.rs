//! Testes de integração do storage com banco temporário/em memória.

use trama_core::{
    CoreError, EntryType, InteractionContext, Protocol, ReactionActor, ReactionType,
    SyndicationRecord, SyndicationStatus, UniversalEntry, UniversalReaction, Visibility,
};
use trama_storage_sqlite::{
    ActorProfile, ApFollower, ApiToken, QueueItem, QueueStatus, SqliteStore,
};

fn entrada(id: &str, slug: &str) -> UniversalEntry {
    UniversalEntry {
        id: id.to_string(),
        slug: slug.to_string(),
        canonical_url: format!("https://lumen.pink/notes/{slug}"),
        entry_type: EntryType::Note,
        visibility: Visibility::Public,
        published_at: "2026-12-13T12:00:00Z".to_string(),
        updated_at: None,
        language: "pt-BR".to_string(),
        title: None,
        summary: None,
        body_markdown: "olá, fediverso".to_string(),
        tags: vec!["trama".to_string()],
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

/// O registro de sindicação da fixture: contabilidade do servidor,
/// gravado pela porta própria — não mora mais na entrada (D2).
fn registro(id: &str) -> SyndicationRecord {
    SyndicationRecord {
        protocol: Protocol::ActivityPub,
        external_id: format!("https://lumen.pink/ap/objects/{id}"),
        external_cid: Some("cid-123".to_string()),
        public_url: None,
        status: SyndicationStatus::Published,
        synced_at: "2026-12-13T12:01:00Z".to_string(),
    }
}

fn reacao(id: &str, entry_id: &str, external_id: &str) -> UniversalReaction {
    UniversalReaction {
        id: id.to_string(),
        entry_id: entry_id.to_string(),
        protocol: Protocol::ActivityPub,
        external_id: external_id.to_string(),
        reaction_type: ReactionType::Reply,
        actor: ReactionActor {
            native_id: Some("https://mastodon.exemplo/users/maria".to_string()),
            name: Some("Maria".to_string()),
            handle: Some("@maria@mastodon.exemplo".to_string()),
            profile_url: None,
            avatar_url: None,
        },
        content_html: Some("<p>oi</p>".to_string()),
        parent_reaction_id: None,
        created_at: "2026-12-13T12:05:00Z".to_string(),
        ingested_at: "2026-12-13T12:06:00Z".to_string(),
    }
}

#[test]
fn round_trip_de_entrada_com_sindicacao() {
    let store = SqliteStore::open_in_memory().unwrap();
    let mut entry = entrada("e1", "primeira-nota");
    // O fato público (a URL sindicada) mora na entrada; o registro que
    // o produziu mora na tabela e é gravado pela porta (SPEC-026, D2).
    // Na leitura, o `syndicated` é derivado do registro Published.
    entry.syndicated = vec!["https://lumen.pink/ap/objects/e1".to_string()];
    store.save_entry(&entry).unwrap();
    store.record_syndication("e1", &registro("e1")).unwrap();

    let lida = store.entry_by_id("e1").unwrap().unwrap();
    assert_eq!(lida, entry);
    assert_eq!(
        store.entry_by_slug("primeira-nota").unwrap().unwrap().id,
        "e1"
    );
    assert_eq!(
        store
            .entry_by_canonical_url("https://lumen.pink/notes/primeira-nota")
            .unwrap()
            .unwrap()
            .id,
        "e1"
    );
    // Resolução reversa por external_id e por CID (ADR-004).
    assert_eq!(
        store
            .resolve_syndication(Protocol::ActivityPub, "https://lumen.pink/ap/objects/e1")
            .unwrap()
            .as_deref(),
        Some("e1")
    );
    assert_eq!(
        store
            .resolve_syndication_cid(Protocol::ActivityPub, "cid-123")
            .unwrap()
            .as_deref(),
        Some("e1")
    );
}

#[test]
fn slug_e_url_duplicados_sao_conflito() {
    let store = SqliteStore::open_in_memory().unwrap();
    store.save_entry(&entrada("e1", "nota")).unwrap();

    let mut outra = entrada("e2", "nota");
    outra.canonical_url = "https://lumen.pink/notes/outra".to_string();
    assert!(matches!(
        store.save_entry(&outra),
        Err(CoreError::Conflict(_))
    ));

    let mut outra = entrada("e2", "outra-nota");
    outra.canonical_url = "https://lumen.pink/notes/nota".to_string();
    assert!(matches!(
        store.save_entry(&outra),
        Err(CoreError::Conflict(_))
    ));

    // Atualizar a mesma entrada não é conflito.
    let mut editada = entrada("e1", "nota");
    editada.body_markdown = "editado".to_string();
    store.save_entry(&editada).unwrap();
    assert_eq!(
        store.entry_by_id("e1").unwrap().unwrap().body_markdown,
        "editado"
    );
}

#[test]
fn soft_delete_some_das_leituras() {
    let store = SqliteStore::open_in_memory().unwrap();
    store.save_entry(&entrada("e1", "nota")).unwrap();
    assert!(store.delete_entry("e1", "2026-12-13T13:00:00Z").unwrap());
    assert!(!store.delete_entry("e1", "2026-12-13T13:01:00Z").unwrap());
    assert!(store.entry_by_id("e1").unwrap().is_none());
    assert!(store.recent_entries(10).unwrap().is_empty());
    assert!(store
        .resolve_syndication(Protocol::ActivityPub, "https://lumen.pink/ap/objects/e1")
        .unwrap()
        .is_none());
}

#[test]
fn upsert_de_reacao_preserva_id_e_pai() {
    let store = SqliteStore::open_in_memory().unwrap();
    store.save_entry(&entrada("e1", "nota")).unwrap();

    let mut pai = reacao("r-pai", "e1", "https://mastodon.exemplo/statuses/1");
    pai.reaction_type = ReactionType::Reply;
    store.upsert_reaction(&pai).unwrap();

    let mut filha = reacao("r-filha", "e1", "https://mastodon.exemplo/statuses/2");
    filha.parent_reaction_id = Some("r-pai".to_string());
    store.upsert_reaction(&filha).unwrap();

    // Edição remota chega com id local novo e sem pai: id e pai sobrevivem.
    let mut editada = reacao("r-outro-id", "e1", "https://mastodon.exemplo/statuses/2");
    editada.content_html = Some("<p>oi, editado</p>".to_string());
    store.upsert_reaction(&editada).unwrap();

    let lida = store
        .reaction_by_external(Protocol::ActivityPub, "https://mastodon.exemplo/statuses/2")
        .unwrap()
        .unwrap();
    assert_eq!(lida.id, "r-filha");
    assert_eq!(lida.parent_reaction_id.as_deref(), Some("r-pai"));
    assert_eq!(lida.content_html.as_deref(), Some("<p>oi, editado</p>"));
    assert_eq!(store.reactions_for_entry("e1").unwrap().len(), 2);
}

#[test]
fn tombstone_impede_ressurreicao() {
    let store = SqliteStore::open_in_memory().unwrap();
    store.save_entry(&entrada("e1", "nota")).unwrap();
    let r = reacao("r1", "e1", "https://mastodon.exemplo/statuses/9");
    store.upsert_reaction(&r).unwrap();

    assert!(store
        .delete_reaction_at(
            Protocol::ActivityPub,
            "https://mastodon.exemplo/statuses/9",
            "2026-12-13T14:00:00Z",
        )
        .unwrap());
    // Polling reencontra a reação excluída: não ressuscita.
    store.upsert_reaction(&r).unwrap();
    assert!(store
        .reaction_by_external(Protocol::ActivityPub, "https://mastodon.exemplo/statuses/9")
        .unwrap()
        .is_none());
    assert!(store.reactions_for_entry("e1").unwrap().is_empty());
    assert!(!store
        .delete_reaction_at(
            Protocol::ActivityPub,
            "https://mastodon.exemplo/statuses/9",
            "2026-12-13T14:01:00Z",
        )
        .unwrap());
}

fn item_fila(id: &str, destination: &str) -> QueueItem {
    QueueItem {
        id: id.to_string(),
        entry_id: Some("e1".to_string()),
        protocol: Protocol::ActivityPub,
        destination: destination.to_string(),
        payload_json: "{}".to_string(),
        status: QueueStatus::Pending,
        attempts: 0,
        next_retry_at: "2026-12-13T12:00:00Z".to_string(),
        lease_until: None,
        lease_owner: None,
        last_error: None,
        created_at: "2026-12-13T12:00:00Z".to_string(),
        updated_at: "2026-12-13T12:00:00Z".to_string(),
    }
}

#[test]
fn fila_nao_duplica_e_claim_e_exclusivo() {
    let store = SqliteStore::open_in_memory().unwrap();
    store.save_entry(&entrada("e1", "nota")).unwrap();

    let id = store
        .enqueue(&item_fila("q1", "https://a.exemplo/inbox"))
        .unwrap();
    // Retry do mesmo destino devolve o item existente, não cria outro.
    let de_novo = store
        .enqueue(&item_fila("q2", "https://a.exemplo/inbox"))
        .unwrap();
    assert_eq!(id, de_novo);
    store
        .enqueue(&item_fila("q3", "https://b.exemplo/inbox"))
        .unwrap();

    // Primeiro worker pega os dois vencidos; o segundo não pega nada
    // enquanto o lease vale.
    let pegos = store
        .claim_due(
            "2026-12-13T12:10:00Z",
            "2026-12-13T12:15:00Z",
            "worker-1",
            10,
        )
        .unwrap();
    assert_eq!(pegos.len(), 2);
    assert!(pegos.iter().all(|i| i.status == QueueStatus::Sending));
    assert!(pegos.iter().all(|i| i.attempts == 1));
    let nada = store
        .claim_due(
            "2026-12-13T12:11:00Z",
            "2026-12-13T12:16:00Z",
            "worker-2",
            10,
        )
        .unwrap();
    assert!(nada.is_empty());

    // Lease vencido (worker morreu) libera o item para outro claim.
    let recuperados = store
        .claim_due(
            "2026-12-13T12:20:00Z",
            "2026-12-13T12:25:00Z",
            "worker-2",
            10,
        )
        .unwrap();
    assert_eq!(recuperados.len(), 2);
    assert!(recuperados.iter().all(|i| i.attempts == 2));

    // Concluir libera novo enqueue para o mesmo destino (update posterior).
    assert!(store
        .complete_queue_item("q1", "2026-12-13T12:21:00Z")
        .unwrap());
    let novo = store
        .enqueue(&item_fila("q4", "https://a.exemplo/inbox"))
        .unwrap();
    assert_eq!(novo, "q4");

    // Falha agenda retry; morte encerra.
    assert!(store
        .fail_queue_item(
            "q3",
            "timeout",
            "2026-12-13T13:00:00Z",
            false,
            "2026-12-13T12:22:00Z",
        )
        .unwrap());
    let q3 = store.queue_item("q3").unwrap().unwrap();
    assert_eq!(q3.status, QueueStatus::Failed);
    assert_eq!(q3.last_error.as_deref(), Some("timeout"));
}

#[test]
fn blocklist_por_dominio_e_ator() {
    let store = SqliteStore::open_in_memory().unwrap();
    store
        .block(
            "domain",
            "Spam.Exemplo.",
            Some("spam"),
            "2026-12-13T12:00:00Z",
        )
        .unwrap();
    assert!(store.is_blocked("https://spam.exemplo/users/bot").unwrap());
    assert!(!store
        .is_blocked("https://mastodon.exemplo/users/maria")
        .unwrap());

    store
        .block(
            "actor",
            "https://mastodon.exemplo/users/chato",
            None,
            "2026-12-13T12:00:00Z",
        )
        .unwrap();
    assert!(store
        .is_blocked("https://mastodon.exemplo/users/chato")
        .unwrap());
    assert_eq!(store.blocklist().unwrap().len(), 2);

    assert!(store.unblock("domain", "spam.exemplo").unwrap());
    assert!(!store.is_blocked("https://spam.exemplo/users/bot").unwrap());
}

#[test]
fn token_revogado_nao_autentica() {
    let store = SqliteStore::open_in_memory().unwrap();
    let token = ApiToken {
        id: "t1".to_string(),
        name: "cli".to_string(),
        token_hash: "hash-do-token".to_string(),
        scopes: vec!["post:write".to_string()],
        created_at: "2026-12-13T12:00:00Z".to_string(),
        last_used_at: None,
        revoked_at: None,
        origin: "api".to_string(),
        client_id: None,
    };
    store.create_api_token(&token).unwrap();
    let auth = store
        .authenticate_api_token("hash-do-token")
        .unwrap()
        .unwrap();
    assert_eq!(auth.scopes, vec!["post:write".to_string()]);
    assert_eq!(auth.origin, "api");
    assert!(auth.client_id.is_none());

    assert!(store
        .revoke_api_token("t1", "2026-12-13T13:00:00Z")
        .unwrap());
    assert!(store
        .authenticate_api_token("hash-do-token")
        .unwrap()
        .is_none());
}

#[test]
fn seguidoras_e_perfil() {
    let store = SqliteStore::open_in_memory().unwrap();
    store
        .upsert_follower(&ApFollower {
            actor_uri: "https://mastodon.exemplo/users/maria".to_string(),
            inbox_url: "https://mastodon.exemplo/users/maria/inbox".to_string(),
            shared_inbox_url: Some("https://mastodon.exemplo/inbox".to_string()),
            state: "accepted".to_string(),
            followed_at: "2026-12-13T12:00:00Z".to_string(),
            updated_at: "2026-12-13T12:00:00Z".to_string(),
        })
        .unwrap();
    assert_eq!(store.followers(Some("accepted")).unwrap().len(), 1);
    assert!(store.followers(Some("pending")).unwrap().is_empty());
    assert!(store
        .remove_follower("https://mastodon.exemplo/users/maria")
        .unwrap());

    assert!(store.actor_profile().unwrap().is_none());
    let perfil = ActorProfile {
        handle: "lumen".to_string(),
        display_name: Some("Lumen".to_string()),
        summary: None,
        avatar_url: None,
        base_url: "https://lumen.pink".to_string(),
        ap_actor_uri: Some("https://lumen.pink/ap/actor".to_string()),
        ap_public_key_pem: Some("-----BEGIN PUBLIC KEY-----".to_string()),
        ap_key_id: Some("https://lumen.pink/ap/actor#main-key".to_string()),
        ap_key_algorithm: Some("rsa_sha256".to_string()),
        extensions: serde_json::json!({}),
        updated_at: "2026-12-13T12:00:00Z".to_string(),
    };
    store.save_actor_profile(&perfil).unwrap();
    assert_eq!(store.actor_profile().unwrap().unwrap(), perfil);
}

#[test]
fn ator_remoto_e_atividade_processada() {
    use trama_storage_sqlite::{unix_from_rfc3339, RemoteActor};
    let store = SqliteStore::open_in_memory().unwrap();
    let actor = RemoteActor {
        actor_uri: "https://mastodon.exemplo/users/maria".to_string(),
        inbox_url: "https://mastodon.exemplo/users/maria/inbox".to_string(),
        shared_inbox_url: Some("https://mastodon.exemplo/inbox".to_string()),
        public_key_pem: "-----BEGIN PUBLIC KEY-----\nfake\n-----END PUBLIC KEY-----".to_string(),
        public_key_id: Some("https://mastodon.exemplo/users/maria#main-key".to_string()),
        name: Some("Maria".to_string()),
        handle: Some("@maria@mastodon.exemplo".to_string()),
        profile_url: Some("https://mastodon.exemplo/@maria".to_string()),
        avatar_url: None,
        fetched_at: "2026-12-13T12:00:00Z".to_string(),
        updated_at: "2026-12-13T12:00:00Z".to_string(),
    };
    store.upsert_remote_actor(&actor).unwrap();
    assert_eq!(store.remote_actor(&actor.actor_uri).unwrap(), Some(actor));
    assert!(store
        .remote_actor("https://outra.exemplo/users/x")
        .unwrap()
        .is_none());

    assert!(!store
        .activity_processed("https://mastodon.exemplo/activities/1")
        .unwrap());
    store
        .record_processed_activity(
            "https://mastodon.exemplo/activities/1",
            "Follow",
            "2026-12-13T12:00:00Z",
        )
        .unwrap();
    assert!(store
        .activity_processed("https://mastodon.exemplo/activities/1")
        .unwrap());
    // Repetir o registro é no-op, não erro.
    store
        .record_processed_activity(
            "https://mastodon.exemplo/activities/1",
            "Follow",
            "2026-12-13T12:01:00Z",
        )
        .unwrap();

    // Round-trip do parse de RFC 3339 usado no TTL do cache.
    assert_eq!(unix_from_rfc3339("1970-01-01T00:00:00Z"), Some(0));
    assert_eq!(
        unix_from_rfc3339("2026-12-13T12:00:00Z"),
        Some(1_797_163_200)
    );
    assert_eq!(unix_from_rfc3339("13/12/2026"), None);
}

#[test]
fn fila_aceita_item_sem_entrada_e_release_nao_gasta_tentativa() {
    let store = SqliteStore::open_in_memory().unwrap();
    // Accept de Follow não tem entrada: entry_id None entra e sai da fila.
    let mut accept = item_fila("qa", "ap:https://a.exemplo/inbox#accept-1");
    accept.entry_id = None;
    store.enqueue(&accept).unwrap();
    // Dedup também vale sem entrada (IS na consulta, não =).
    let mut repetido = accept.clone();
    repetido.id = "qb".to_string();
    let de_novo = store.enqueue(&repetido).unwrap();
    assert_eq!(de_novo, "qa");

    let pegos = store
        .claim_due(
            "2026-12-13T12:10:00Z",
            "2026-12-13T12:15:00Z",
            "worker-ap",
            10,
        )
        .unwrap();
    assert_eq!(pegos.len(), 1);
    assert_eq!(pegos[0].attempts, 1);
    assert_eq!(pegos[0].entry_id, None);

    // Release: volta a pending com a tentativa desfeita.
    assert!(store
        .release_queue_item("qa", "2026-12-13T12:11:00Z")
        .unwrap());
    let item = store.queue_item("qa").unwrap().unwrap();
    assert_eq!(item.status, QueueStatus::Pending);
    assert_eq!(item.attempts, 0);
}

#[test]
fn banco_em_arquivo_persiste_e_migra_uma_vez() {
    let dir = std::env::temp_dir().join(format!("trama-storage-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("trama.db");
    let _ = std::fs::remove_file(&path);

    {
        let store = SqliteStore::open(&path).unwrap();
        assert_eq!(store.schema_version().unwrap(), 13);
        store.save_entry(&entrada("e1", "nota")).unwrap();
    }
    {
        // Reabrir não reaplica migração nem perde dado.
        let store = SqliteStore::open(&path).unwrap();
        assert_eq!(store.schema_version().unwrap(), 13);
        assert!(store.entry_by_id("e1").unwrap().is_some());
    }
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- Moderação (ticket #13, SPEC-011) -------------------------------------

const AGORA: &str = "2026-12-13T13:00:00Z";

#[test]
fn diario_de_moderacao_registra_e_lista_mais_novo_primeiro() {
    let store = SqliteStore::open_in_memory().unwrap();
    store
        .record_moderation_action(
            "block_domain",
            "domain",
            "spam.exemplo",
            Some("rede de spam"),
            AGORA,
        )
        .unwrap();
    store
        .record_moderation_action(
            "remove_reaction",
            "reaction",
            "https://x.exemplo/1",
            None,
            AGORA,
        )
        .unwrap();
    let log = store.moderation_log_recent(10).unwrap();
    assert_eq!(log.len(), 2);
    assert_eq!(log[0].action, "remove_reaction");
    assert_eq!(log[1].action, "block_domain");
    assert_eq!(log[1].reason.as_deref(), Some("rede de spam"));
    assert_eq!(log[1].target_kind, "domain");
}

#[test]
fn silenciar_dominio_e_reversivel_e_nao_e_blocklist() {
    let store = SqliteStore::open_in_memory().unwrap();
    assert!(!store.is_domain_silenced("barulhento.exemplo").unwrap());
    store
        .silence_domain("Barulhento.Exemplo.", Some("muito ruído"), AGORA)
        .unwrap();
    assert!(store.is_domain_silenced("barulhento.exemplo").unwrap());
    assert!(store
        .is_actor_domain_silenced("https://barulhento.exemplo/users/eva")
        .unwrap());
    // Silenciar não bloqueia: são tabelas e semânticas distintas.
    assert!(!store
        .is_blocked("https://barulhento.exemplo/users/eva")
        .unwrap());
    let listed = store.silenced_domains().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].domain, "barulhento.exemplo");
    assert!(store.unsilence_domain("barulhento.exemplo").unwrap());
    assert!(!store.is_domain_silenced("barulhento.exemplo").unwrap());
    assert!(!store.unsilence_domain("barulhento.exemplo").unwrap());
}

#[test]
fn varredura_de_bloqueio_tombstoneia_por_ator_e_por_dominio() {
    let store = SqliteStore::open_in_memory().unwrap();
    store.save_entry(&entrada("e1", "nota")).unwrap();
    store
        .upsert_reaction(&reacao("r1", "e1", "https://mastodon.exemplo/statuses/1"))
        .unwrap();
    let mut outra = reacao("r2", "e1", "https://mastodon.exemplo/statuses/2");
    outra.actor.native_id = Some("https://outra.exemplo/users/joao".to_string());
    store.upsert_reaction(&outra).unwrap();

    // Por ator: só a reação da Maria cai.
    assert_eq!(
        store
            .tombstone_reactions_by_actor("https://mastodon.exemplo/users/maria", AGORA)
            .unwrap(),
        1
    );
    let records = store.reaction_records_for_entry("e1", None, true).unwrap();
    assert!(records
        .iter()
        .find(|r| r.reaction.id == "r1")
        .unwrap()
        .is_tombstoned());
    assert!(!records
        .iter()
        .find(|r| r.reaction.id == "r2")
        .unwrap()
        .is_tombstoned());

    // Por domínio: a do João cai pelo host do native_id.
    assert_eq!(
        store
            .tombstone_reactions_by_domain("outra.exemplo", AGORA)
            .unwrap(),
        1
    );
    assert!(store
        .reaction_records_for_entry("e1", None, false)
        .unwrap()
        .is_empty());
    // Varredura repetida não conta o que já caiu.
    assert_eq!(
        store
            .tombstone_reactions_by_domain("outra.exemplo", AGORA)
            .unwrap(),
        0
    );
}

#[test]
fn bloquear_dominio_cancela_entregas_pendentes_dele() {
    let store = SqliteStore::open_in_memory().unwrap();
    store.save_entry(&entrada("e1", "nota")).unwrap();
    store
        .enqueue(&item_fila(
            "q1",
            "ap:https://spam.exemplo/inbox#https://lumen.pink/ap/activities/1",
        ))
        .unwrap();
    store
        .enqueue(&item_fila(
            "q2",
            "ap:https://boa.exemplo/inbox#https://lumen.pink/ap/activities/1",
        ))
        .unwrap();
    store
        .enqueue(&item_fila("q3", "webmention-out:https://spam.exemplo/post"))
        .unwrap();

    let cancelled = store
        .cancel_queue_items_for_domain("spam.exemplo", "domínio bloqueado", AGORA)
        .unwrap();
    assert_eq!(cancelled, 2);
    let q1 = store.queue_item("q1").unwrap().unwrap();
    assert_eq!(q1.status, QueueStatus::Dead);
    assert_eq!(q1.last_error.as_deref(), Some("domínio bloqueado"));
    assert_eq!(
        store.queue_item("q2").unwrap().unwrap().status,
        QueueStatus::Pending
    );
    assert_eq!(
        store.queue_item("q3").unwrap().unwrap().status,
        QueueStatus::Dead
    );
}

#[test]
fn follow_pendente_guarda_a_atividade_original() {
    let store = SqliteStore::open_in_memory().unwrap();
    let follow = r#"{"id":"https://x.exemplo/follows/1","type":"Follow"}"#;
    store
        .save_pending_follow("https://x.exemplo/users/eva", follow, AGORA)
        .unwrap();
    assert_eq!(
        store
            .pending_follow("https://x.exemplo/users/eva")
            .unwrap()
            .as_deref(),
        Some(follow)
    );
    assert!(store
        .clear_pending_follow("https://x.exemplo/users/eva")
        .unwrap());
    assert!(store
        .pending_follow("https://x.exemplo/users/eva")
        .unwrap()
        .is_none());
}

#[test]
fn visibilidade_followers_sobrevive_ao_round_trip() {
    let store = SqliteStore::open_in_memory().unwrap();
    let mut entry = entrada("e1", "so-seguidoras");
    entry.visibility = Visibility::Followers;
    store.save_entry(&entry).unwrap();
    let back = store.entry_by_id("e1").unwrap().unwrap();
    assert_eq!(back.visibility, Visibility::Followers);
}

#[test]
fn syndications_of_devolve_os_registros_gravados() {
    let store = SqliteStore::open_in_memory().unwrap();
    store.save_entry(&entrada("e1", "primeira-nota")).unwrap();
    assert!(store.syndications_of("e1").unwrap().is_empty());
    let registro = registro("e1");
    store.record_syndication("e1", &registro).unwrap();
    assert_eq!(store.syndications_of("e1").unwrap(), vec![registro]);
}

#[test]
fn copias_do_mesmo_protocolo_coexistem_por_entrada() {
    // #76 (SPEC-028): as cópias declaradas via Micropub são N URLs
    // sob o mesmo protocolo (`indie_web`) na mesma entrada — a
    // chave `(entry_id, protocol, external_id)` as guarda todas, e
    // o `syndicated` derivado as devolve todas.
    let store = SqliteStore::open_in_memory().unwrap();
    store.save_entry(&entrada("e1", "primeira-nota")).unwrap();
    let declarada = |url: &str| SyndicationRecord {
        protocol: Protocol::IndieWeb,
        external_id: url.to_string(),
        external_cid: None,
        public_url: Some(url.to_string()),
        status: SyndicationStatus::Published,
        synced_at: "2026-12-20T12:01:00Z".to_string(),
    };
    store
        .record_syndication("e1", &declarada("https://www.instagram.com/p/1/"))
        .unwrap();
    store
        .record_syndication("e1", &declarada("https://www.threads.com/@lumen/post/2"))
        .unwrap();
    store
        .record_syndication("e1", &declarada("https://facebook.com/100/posts/3"))
        .unwrap();

    assert_eq!(store.syndications_of("e1").unwrap().len(), 3);
    let lida = store.entry_by_id("e1").unwrap().unwrap();
    assert_eq!(
        lida.syndicated,
        vec![
            "https://www.instagram.com/p/1/".to_string(),
            "https://www.threads.com/@lumen/post/2".to_string(),
            "https://facebook.com/100/posts/3".to_string(),
        ]
    );
}

#[test]
fn remove_syndication_apaga_so_a_copia_nomeada() {
    // #76 (SPEC-028): a sincronização do update Micropub remove
    // cópia por cópia, sem tocar nas outras do mesmo protocolo.
    let store = SqliteStore::open_in_memory().unwrap();
    store.save_entry(&entrada("e1", "primeira-nota")).unwrap();
    let declarada = |url: &str| SyndicationRecord {
        protocol: Protocol::IndieWeb,
        external_id: url.to_string(),
        external_cid: None,
        public_url: Some(url.to_string()),
        status: SyndicationStatus::Published,
        synced_at: "2026-12-20T12:01:00Z".to_string(),
    };
    store
        .record_syndication("e1", &declarada("https://www.instagram.com/p/1/"))
        .unwrap();
    store
        .record_syndication("e1", &declarada("https://www.threads.com/@lumen/post/2"))
        .unwrap();

    assert!(store
        .remove_syndication("e1", Protocol::IndieWeb, "https://www.instagram.com/p/1/")
        .unwrap());
    // Segunda remoção da mesma cópia: nada para remover.
    assert!(!store
        .remove_syndication("e1", Protocol::IndieWeb, "https://www.instagram.com/p/1/")
        .unwrap());
    let restantes = store.syndications_of("e1").unwrap();
    assert_eq!(restantes.len(), 1);
    assert_eq!(
        restantes[0].external_id,
        "https://www.threads.com/@lumen/post/2"
    );
}

#[test]
fn leitura_incluindo_apagadas_enxerga_tombstone() {
    let store = SqliteStore::open_in_memory().unwrap();
    store.save_entry(&entrada("e1", "primeira-nota")).unwrap();
    assert!(store.delete_entry("e1", "2026-12-13T13:00:00Z").unwrap());
    // A leitura pública não vê; a de gestão vê, com o carimbo.
    assert!(store.entry_by_id("e1").unwrap().is_none());
    let (lida, deleted_at) = store
        .entry_by_canonical_url_including_deleted("https://lumen.pink/notes/primeira-nota")
        .unwrap()
        .unwrap();
    assert_eq!(lida.id, "e1");
    assert_eq!(deleted_at.as_deref(), Some("2026-12-13T13:00:00Z"));
}

#[test]
fn soft_delete_libera_copias_declaradas_e_mantem_pipeline() {
    // #92 (SPEC-033): apagar (soft) uma entrada libera as cópias
    // que ela declarava (`indie_web`) — é o que permite ao repost
    // declarar as mesmas URLs. O registro de pipeline
    // (ActivityPub) é contabilidade de entrega e fica, como fica
    // a linha da entrada.
    let store = SqliteStore::open_in_memory().unwrap();
    store.save_entry(&entrada("e1", "primeira-nota")).unwrap();
    let declarada = SyndicationRecord {
        protocol: Protocol::IndieWeb,
        external_id: "https://www.instagram.com/p/DhEdk2Oj9uK/".to_string(),
        external_cid: None,
        public_url: Some("https://www.instagram.com/p/DhEdk2Oj9uK/".to_string()),
        status: SyndicationStatus::Published,
        synced_at: "2026-12-22T12:01:00Z".to_string(),
    };
    store.record_syndication("e1", &declarada).unwrap();
    store.record_syndication("e1", &registro("e1")).unwrap();

    assert!(store.delete_entry("e1", "2026-12-22T13:00:00Z").unwrap());

    // Só o registro de pipeline resta; a cópia declarada saiu.
    assert_eq!(store.syndications_of("e1").unwrap(), vec![registro("e1")]);

    // E a URL liberada pode ser declarada pela entrada do repost.
    store.save_entry(&entrada("e2", "repost")).unwrap();
    store.record_syndication("e2", &declarada).unwrap();
    assert_eq!(
        store
            .resolve_syndication(
                Protocol::IndieWeb,
                "https://www.instagram.com/p/DhEdk2Oj9uK/"
            )
            .unwrap()
            .as_deref(),
        Some("e2")
    );
}

#[test]
fn save_entry_with_syndications_e_atomica_no_conflito() {
    // #92 (SPEC-033): a porta combinada grava entrada + cópias
    // declaradas numa transação só — conflito no meio do loop
    // desfaz tudo, sem entrada pela metade nem registro órfão.
    let store = SqliteStore::open_in_memory().unwrap();
    store.save_entry(&entrada("e1", "primeira-nota")).unwrap();
    let declarada = |url: &str| SyndicationRecord {
        protocol: Protocol::IndieWeb,
        external_id: url.to_string(),
        external_cid: None,
        public_url: Some(url.to_string()),
        status: SyndicationStatus::Published,
        synced_at: "2026-12-22T12:01:00Z".to_string(),
    };
    store
        .record_syndication("e1", &declarada("https://www.instagram.com/p/DhEdk2Oj9uK/"))
        .unwrap();

    // e2 declara [Threads, Instagram]: o Threads gravaria, o
    // Instagram é de e1, viva — a transação inteira desfaz.
    let copias = vec![
        declarada("https://www.threads.com/@lumenpink/post/DhEdrRTj2tB"),
        declarada("https://www.instagram.com/p/DhEdk2Oj9uK/"),
    ];
    assert!(store
        .save_entry_with_syndications(&entrada("e2", "repost"), &copias)
        .is_err());
    assert!(store.entry_by_id("e2").unwrap().is_none());
    assert!(store
        .resolve_syndication(
            Protocol::IndieWeb,
            "https://www.threads.com/@lumenpink/post/DhEdrRTj2tB"
        )
        .unwrap()
        .is_none());

    // O caminho feliz grava os dois lados de uma vez.
    store
        .save_entry_with_syndications(
            &entrada("e2", "repost"),
            &[declarada(
                "https://www.threads.com/@lumenpink/post/DhEdrRTj2tB",
            )],
        )
        .unwrap();
    assert_eq!(store.syndications_of("e2").unwrap().len(), 1);
    assert_eq!(
        store.entry_by_id("e2").unwrap().unwrap().syndicated,
        vec!["https://www.threads.com/@lumenpink/post/DhEdrRTj2tB".to_string()]
    );
}

#[test]
fn delete_repetido_e_noop_sem_efeitos() {
    // #92 (SPEC-033): quem libera as cópias é a transição
    // vivo→apagado. Um segundo `delete_entry` na mesma entrada
    // devolve `false` e não toca em nada — nem numa linha
    // `indie_web` que tenha ido parar no tombstone depois da
    // exclusão (registro tardio, corrida de pipeline). Limpar
    // tombstone legado é papel da migração 12, não do no-op.
    let store = SqliteStore::open_in_memory().unwrap();
    store.save_entry(&entrada("e1", "primeira-nota")).unwrap();
    let declarada = SyndicationRecord {
        protocol: Protocol::IndieWeb,
        external_id: "https://www.instagram.com/p/DhEdk2Oj9uK/".to_string(),
        external_cid: None,
        public_url: Some("https://www.instagram.com/p/DhEdk2Oj9uK/".to_string()),
        status: SyndicationStatus::Published,
        synced_at: "2026-12-22T12:01:00Z".to_string(),
    };
    store.record_syndication("e1", &declarada).unwrap();
    assert!(store.delete_entry("e1", "2026-12-22T13:00:00Z").unwrap());
    assert!(store.syndications_of("e1").unwrap().is_empty());

    store.record_syndication("e1", &declarada).unwrap();
    assert!(!store.delete_entry("e1", "2026-12-22T13:05:00Z").unwrap());
    assert_eq!(store.syndications_of("e1").unwrap(), vec![declarada]);
}

#[test]
fn migracao_12_libera_copias_de_tombstones_legados() {
    // #92 (SPEC-033): o banco de produção carrega tombstones do
    // código antigo, que não liberava as cópias ao apagar — a
    // entrada antiga do Nemo é um deles. A migração 12 estabelece
    // o invariante nos dados existentes: ao reabrir um banco na
    // versão 11 com esse estado, as linhas `indie_web` de
    // entradas apagadas somem; as de pipeline e as de entradas
    // vivas ficam.
    let dir = std::env::temp_dir().join(format!("trama-storage-migracao12-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("trama.db");
    let _ = std::fs::remove_file(&path);

    let declarada = |url: &str| SyndicationRecord {
        protocol: Protocol::IndieWeb,
        external_id: url.to_string(),
        external_cid: None,
        public_url: Some(url.to_string()),
        status: SyndicationStatus::Published,
        synced_at: "2026-12-22T12:01:00Z".to_string(),
    };

    {
        let store = SqliteStore::open(&path).unwrap();
        store.save_entry(&entrada("e1", "nota-apagada")).unwrap();
        store.save_entry(&entrada("e2", "nota-viva")).unwrap();
        store
            .record_syndication("e1", &declarada("https://www.instagram.com/p/DhEdk2Oj9uK/"))
            .unwrap();
        store.record_syndication("e1", &registro("e1")).unwrap();
        store
            .record_syndication(
                "e2",
                &declarada("https://www.threads.com/@lumenpink/post/DhEdrRTj2tB"),
            )
            .unwrap();
    }
    {
        // O estado legado, montado à mão: `e1` apagada pelo
        // caminho antigo (só o carimbo, sem liberar as cópias) e
        // o banco de volta à versão 11.
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute(
            "UPDATE entries SET deleted_at = '2026-12-22T12:30:00Z' WHERE id = 'e1'",
            [],
        )
        .unwrap();
        conn.execute("DELETE FROM schema_migrations WHERE version >= 12", [])
            .unwrap();
        conn.pragma_update(None, "user_version", 11).unwrap();
    }
    {
        let store = SqliteStore::open(&path).unwrap();
        assert_eq!(store.schema_version().unwrap(), 13);
        // Da apagada, só o registro de pipeline resta.
        assert_eq!(store.syndications_of("e1").unwrap(), vec![registro("e1")]);
        // A viva não foi tocada.
        assert_eq!(store.syndications_of("e2").unwrap().len(), 1);
        // E a URL do tombstone pode ser declarada por outra.
        store.save_entry(&entrada("e3", "repost")).unwrap();
        store
            .record_syndication("e3", &declarada("https://www.instagram.com/p/DhEdk2Oj9uK/"))
            .unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn migracao_13_libera_o_evento_password_reset() {
    // #98 (SPEC-023): o banco de produção está na versão 12, com
    // o CHECK original da trilha de identidade — que recusa o
    // kind `password_reset`. A migração 13 recria a tabela com a
    // lista nova: ao reabrir um banco na versão 12 com eventos
    // já registrados, os eventos sobrevivem e o kind novo passa
    // a ser aceito.
    let dir = std::env::temp_dir().join(format!("trama-storage-migracao13-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("trama.db");
    let _ = std::fs::remove_file(&path);

    {
        let store = SqliteStore::open(&path).unwrap();
        store
            .record_identity_event("setup", None, "2026-12-16T10:00:00Z")
            .unwrap();
        store
            .record_identity_event("password_change", None, "2026-12-16T10:05:00Z")
            .unwrap();
    }
    {
        // O estado legado, montado à mão: a tabela de volta ao
        // CHECK da migração 2 e o banco de volta à versão 12.
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE identity_events_old (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                kind TEXT NOT NULL CHECK (kind IN ('setup', 'key_rotation', 'password_change')),
                detail TEXT,
                created_at TEXT NOT NULL
            );
            INSERT INTO identity_events_old (id, kind, detail, created_at)
            SELECT id, kind, detail, created_at FROM identity_events;
            DROP TABLE identity_events;
            ALTER TABLE identity_events_old RENAME TO identity_events;
            DELETE FROM schema_migrations WHERE version = 13;",
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 12).unwrap();
        // Na versão 12, o kind novo é recusado pelo CHECK.
        assert!(conn
            .execute(
                "INSERT INTO identity_events (kind, detail, created_at)
                 VALUES ('password_reset', NULL, '2026-12-23T10:00:00Z')",
                [],
            )
            .is_err());
    }
    {
        let store = SqliteStore::open(&path).unwrap();
        assert_eq!(store.schema_version().unwrap(), 13);
        // Os eventos antigos sobrevivem à recriação da tabela.
        let kinds: Vec<String> = store
            .identity_events()
            .unwrap()
            .into_iter()
            .map(|event| event.kind)
            .collect();
        assert_eq!(
            kinds,
            vec!["setup".to_string(), "password_change".to_string()]
        );
        // E o kind novo passa a ser aceito.
        store
            .record_identity_event("password_reset", None, "2026-12-23T10:00:00Z")
            .unwrap();
        let kinds: Vec<String> = store
            .identity_events()
            .unwrap()
            .into_iter()
            .map(|event| event.kind)
            .collect();
        assert_eq!(kinds.len(), 3);
        assert_eq!(kinds[2], "password_reset");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
