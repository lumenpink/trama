//! Webmention entrada e saída sobre a fila de federação (ticket #7).
//!
//! Entrada e saída reusam a `federation_queue` existente, com destino
//! prefixado para os dois sentidos nunca colidirem na unicidade
//! entrada+protocolo+destino:
//!
//! - `webmention-in:{source}` — verificar a menção recebida;
//! - `webmention-out:{target}` — descobrir endpoint e enviar.
//!
//! O POST /webmention só valida e enfileira (202); quem busca a source é o
//! worker ([`process_due`]), com claim/lease/retry da fila. Reação só nasce
//! depois da verificação: link confirmado e conteúdo parseado pelo adapter,
//! a gravação é do pipeline único de reações (#10, `trama-reactions`) —
//! blocklist, anti-eco, dedup e sanitização moram lá. Menção removida (link
//! sumiu, 404/410) vira tombstone pelo pipeline; falha transitória de rede
//! preserva a reação e tenta de novo.

use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use trama_adapter_indieweb::{
    discover_endpoint, is_publicly_renderable, outbound_targets, parse_mention, urls_equivalent,
};
use trama_core::{IncomingReactionCandidate, Protocol, UniversalEntry};
use trama_reactions::{IngestOutcome, ReactionIngestor};
use trama_storage_sqlite::{QueueItem, SqliteStore};
use url::Url;

use crate::fetch::GuardedFetcher;

/// Tentativas antes de um item da fila morrer de vez.
const MAX_ATTEMPTS: u32 = 5;

/// Payload gravado na fila para os dois sentidos.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Payload {
    kind: String,
    source: String,
    target: String,
}

/// Por que um POST /webmention foi recusado já na porta.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reject {
    /// Source ou target não é URL http/https válida.
    BadUrl(String),
    /// Source e target são a mesma URL.
    SameUrl,
    /// Target não é a URL canônica de uma entrada pública/unlisted.
    UnknownTarget,
    /// Banco falhou ao enfileirar.
    Storage(String),
}

impl std::fmt::Display for Reject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Reject::BadUrl(why) => write!(f, "URL inválida: {why}"),
            Reject::SameUrl => write!(f, "source e target são a mesma URL"),
            Reject::UnknownTarget => write!(f, "target desconhecido"),
            Reject::Storage(why) => write!(f, "falha ao enfileirar: {why}"),
        }
    }
}

fn random_id(prefix: &str) -> String {
    let mut bytes = [0u8; 16];
    OsRng.fill_bytes(&mut bytes);
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("{prefix}-{hex}")
}

fn parse_http_url(text: &str) -> Result<Url, Reject> {
    let url = Url::parse(text.trim()).map_err(|error| Reject::BadUrl(error.to_string()))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(Reject::BadUrl(format!(
            "esquema não permitido: {}",
            url.scheme()
        )));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(Reject::BadUrl("URL com credencial embutida".to_string()));
    }
    Ok(url)
}

/// Valida e enfileira uma menção recebida. Devolve o id do item da fila,
/// que é também a URL de estado consultável. Não busca a source aqui:
/// resposta rápida, verificação assíncrona.
pub fn enqueue_inbound(
    store: &SqliteStore,
    source: &str,
    target: &str,
    now: &str,
) -> Result<String, Reject> {
    let source_url = parse_http_url(source)?;
    let target_url = parse_http_url(target)?;
    if urls_equivalent(&source_url, &target_url) {
        return Err(Reject::SameUrl);
    }
    // Target precisa ser a URL canônica de entrada com página pública.
    // Privada/federated_only responde igual a inexistente: não vaza.
    let entry = store
        .entry_by_canonical_url(target.trim())
        .map_err(|error| Reject::Storage(error.to_string()))?
        .filter(is_publicly_renderable)
        .ok_or(Reject::UnknownTarget)?;
    let payload = Payload {
        kind: "inbound".to_string(),
        source: source_url.to_string(),
        target: entry.canonical_url.clone(),
    };
    store
        .enqueue(&QueueItem {
            id: random_id("wm"),
            entry_id: Some(entry.id.clone()),
            protocol: Protocol::IndieWeb,
            destination: format!("webmention-in:{}", payload.source),
            payload_json: serde_json::to_string(&payload).expect("payload serializável"),
            status: trama_storage_sqlite::QueueStatus::Pending,
            attempts: 0,
            next_retry_at: now.to_string(),
            lease_until: None,
            lease_owner: None,
            last_error: None,
            created_at: now.to_string(),
            updated_at: now.to_string(),
        })
        .map_err(|error| Reject::Storage(error.to_string()))
}

/// Enfileira webmentions de saída de uma entrada recém-publicada: um item
/// por alvo externo (interação + links do corpo). Entrada sem página
/// pública não envia nada — webmention vazaria a URL canônica dela.
/// Devolve os ids enfileirados; alvo bloqueado é pulado.
pub fn enqueue_outbound(
    store: &SqliteStore,
    entry: &UniversalEntry,
    now: &str,
) -> Result<Vec<String>, String> {
    if !is_publicly_renderable(entry) {
        return Ok(Vec::new());
    }
    let mut ids = Vec::new();
    for target in outbound_targets(entry) {
        if store.is_blocked(&target).unwrap_or(false) {
            continue;
        }
        let payload = Payload {
            kind: "outbound".to_string(),
            source: entry.canonical_url.clone(),
            target: target.clone(),
        };
        let id = store
            .enqueue(&QueueItem {
                id: random_id("wm"),
                entry_id: Some(entry.id.clone()),
                protocol: Protocol::IndieWeb,
                destination: format!("webmention-out:{target}"),
                payload_json: serde_json::to_string(&payload).expect("payload serializável"),
                status: trama_storage_sqlite::QueueStatus::Pending,
                attempts: 0,
                next_retry_at: now.to_string(),
                lease_until: None,
                lease_owner: None,
                last_error: None,
                created_at: now.to_string(),
                updated_at: now.to_string(),
            })
            .map_err(|error| error.to_string())?;
        ids.push(id);
    }
    Ok(ids)
}

/// O que aconteceu com um item processado, para log e teste.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Menção verificada e gravada como reação.
    ReactionStored,
    /// Menção removida/sem link/bloqueada: reação apagada (tombstone) ou
    /// nunca criada.
    ReactionRemoved,
    /// Webmention de saída entregue.
    Sent,
    /// Alvo sem endpoint webmention: nada a fazer, não é falha.
    NoEndpoint,
    /// Falha transitória: volta para a fila com backoff.
    RetryScheduled(String),
    /// Falha definitiva: item morto.
    Dead(String),
}

/// Processa os itens vencidos da fila (entrada e saída IndieWeb; itens de
/// outros protocolos são devolvidos à fila sem toque — o claim é geral e
/// o worker do ActivityPub é de outro ticket).
pub async fn process_due(
    store: &SqliteStore,
    fetcher: &GuardedFetcher,
    now: &str,
    now_unix: i64,
    owner: &str,
) -> Vec<(String, Outcome)> {
    let lease_until = trama_storage_sqlite::rfc3339_from_unix(now_unix + 120);
    let items = match store.claim_due(now, &lease_until, owner, 10) {
        Ok(items) => items,
        Err(_) => return Vec::new(),
    };
    let mut outcomes = Vec::new();
    for item in items {
        if item.protocol != Protocol::IndieWeb {
            // Não é nosso: devolve sem gastar a tentativa (release desfaz
            // o incremento do claim) e o worker do protocolo pega depois.
            let _ = store.release_queue_item(&item.id, now);
            continue;
        }
        let outcome = process_item(store, fetcher, &item, now, now_unix).await;
        outcomes.push((item.id.clone(), outcome));
    }
    outcomes
}

async fn process_item(
    store: &SqliteStore,
    fetcher: &GuardedFetcher,
    item: &QueueItem,
    now: &str,
    now_unix: i64,
) -> Outcome {
    let payload: Payload = match serde_json::from_str(&item.payload_json) {
        Ok(payload) => payload,
        Err(error) => {
            return finish_failure(
                store,
                item,
                &format!("payload inválido: {error}"),
                false,
                now,
                now_unix,
            )
        }
    };
    match payload.kind.as_str() {
        "inbound" => process_inbound(store, fetcher, item, &payload, now, now_unix).await,
        "outbound" => process_outbound(store, fetcher, item, &payload, now, now_unix).await,
        other => finish_failure(
            store,
            item,
            &format!("tipo de item desconhecido: {other}"),
            false,
            now,
            now_unix,
        ),
    }
}

async fn process_inbound(
    store: &SqliteStore,
    fetcher: &GuardedFetcher,
    item: &QueueItem,
    payload: &Payload,
    now: &str,
    now_unix: i64,
) -> Outcome {
    let (Ok(source), Ok(target)) = (Url::parse(&payload.source), Url::parse(&payload.target))
    else {
        return finish_failure(store, item, "source/target inválidos", false, now, now_unix);
    };

    // Auto-eco: menção vinda da própria casa não vira reação (ADR-004).
    // A página canônica exibe reações como u-comment, mas um link interno
    // entre posts também não é reação de terceiro. "Própria casa" é a
    // autoridade (host + porta efetiva): outra instância no mesmo host
    // em porta diferente é terceiro legítimo (#14).
    if trama_adapter_indieweb::authority_of(&source)
        == trama_adapter_indieweb::authority_of(&target)
    {
        let _ = ReactionIngestor::new(store).tombstone(Protocol::IndieWeb, &payload.source, now);
        let _ = store.complete_queue_item(&item.id, now);
        return Outcome::ReactionRemoved;
    }

    let response = match fetcher.get(&source).await {
        Ok(response) => response,
        Err(error) => {
            return finish_failure(
                store,
                item,
                &error.to_string(),
                error.is_retryable(),
                now,
                now_unix,
            )
        }
    };

    // Source sumiu: menção removida, tombstone pelo pipeline.
    if matches!(response.status, 404 | 410) {
        let _ = ReactionIngestor::new(store).tombstone(Protocol::IndieWeb, &payload.source, now);
        let _ = store.complete_queue_item(&item.id, now);
        return Outcome::ReactionRemoved;
    }
    if !(200..300).contains(&response.status) {
        let retryable = response.status >= 500 || response.status == 429;
        return finish_failure(
            store,
            item,
            &format!("source respondeu {}", response.status),
            retryable,
            now,
            now_unix,
        );
    }
    if let Some(content_type) = response.content_type() {
        if content_type != "text/html" && content_type != "application/xhtml+xml" {
            return finish_failure(
                store,
                item,
                &format!("content-type não é HTML: {content_type}"),
                false,
                now,
                now_unix,
            );
        }
    }

    // Parse contra a URL final: href relativo resolve nela.
    let mention = parse_mention(&response.body_text(), &response.final_url, &target);
    let Some(mention) = mention else {
        // Sem link para o target: menção inválida ou removida. Tombstone
        // para a reação que um dia existiu não ressuscitar.
        let _ = ReactionIngestor::new(store).tombstone(Protocol::IndieWeb, &payload.source, now);
        let _ = store.complete_queue_item(&item.id, now);
        return Outcome::ReactionRemoved;
    };

    // Daqui para a frente é o pipeline único (#10, SPEC-008): blocklist,
    // anti-eco, dedup/tombstone e sanitização moram lá. A verificação
    // (fetch guardado + link confirmado) continua sendo desta borda.
    // Item de webmention sempre nasce de uma entrada; sem ela não há
    // reação para gravar (defensivo: a fila aceita item sem entrada desde
    // a migração 4, para o Accept do ActivityPub).
    if item.entry_id.is_none() {
        return finish_failure(store, item, "item sem entrada", false, now, now_unix);
    }
    // `created_at` preservado na re-verificação: sem dt-published novo,
    // vale o da reação já gravada (comportamento do #7).
    let existing = store
        .reaction_by_external(Protocol::IndieWeb, &payload.source)
        .ok()
        .flatten();
    let raw = serde_json::json!({
        "source": payload.source,
        "target": payload.target,
        "final_url": response.final_url.to_string(),
        "entry_type": mention.entry_type.as_str(),
        "rsvp": mention.rsvp,
        "url": mention.url,
    })
    .to_string();
    let candidate = IncomingReactionCandidate {
        protocol: Protocol::IndieWeb,
        external_id: payload.source.clone(),
        target_identifiers: vec![payload.target.clone()],
        parent_external_id: None,
        reaction_type: mention.reaction_type,
        actor: mention.actor,
        // O parse já sanitizou; o pipeline sanitiza de novo (idempotente)
        // porque é ele quem garante a allowlist para todo protocolo.
        raw_content_html: mention.content_html,
        created_at: mention
            .published_at
            .or_else(|| {
                existing
                    .as_ref()
                    .map(|reaction| reaction.created_at.clone())
            })
            .unwrap_or_else(|| now.to_string()),
        raw_payload: Some(raw),
    };
    match ReactionIngestor::new(store).ingest(&candidate, now) {
        Ok(IngestOutcome::Stored { .. } | IngestOutcome::Updated { .. }) => {
            let _ = store.complete_queue_item(&item.id, now);
            Outcome::ReactionStored
        }
        // Bloqueada, eco ou tombstone: a reação não está (mais) aqui.
        Ok(IngestOutcome::Discarded(_)) => {
            let _ = store.complete_queue_item(&item.id, now);
            Outcome::ReactionRemoved
        }
        Err(error) => finish_failure(store, item, &error.to_string(), true, now, now_unix),
    }
}

async fn process_outbound(
    store: &SqliteStore,
    fetcher: &GuardedFetcher,
    item: &QueueItem,
    payload: &Payload,
    now: &str,
    now_unix: i64,
) -> Outcome {
    let Ok(target) = Url::parse(&payload.target) else {
        return finish_failure(store, item, "target inválido", false, now, now_unix);
    };
    if store.is_blocked(&payload.target).unwrap_or(false) {
        let _ = store.complete_queue_item(&item.id, now);
        return Outcome::NoEndpoint;
    }

    // Descoberta: GET no alvo, Link header primeiro, HTML depois.
    let response = match fetcher.get(&target).await {
        Ok(response) => response,
        Err(error) => {
            return finish_failure(
                store,
                item,
                &error.to_string(),
                error.is_retryable(),
                now,
                now_unix,
            )
        }
    };
    if matches!(response.status, 404 | 410) {
        return finish_failure(
            store,
            item,
            &format!("alvo respondeu {}", response.status),
            false,
            now,
            now_unix,
        );
    }
    if !(200..300).contains(&response.status) {
        let retryable = response.status >= 500 || response.status == 429;
        return finish_failure(
            store,
            item,
            &format!("alvo respondeu {}", response.status),
            retryable,
            now,
            now_unix,
        );
    }
    let html = matches!(
        response.content_type().as_deref(),
        None | Some("text/html") | Some("application/xhtml+xml")
    )
    .then(|| response.body_text());
    let endpoint = discover_endpoint(
        &response.header_values("link"),
        html.as_deref(),
        &response.final_url,
    );
    let Some(endpoint) = endpoint else {
        let _ = store.complete_queue_item(&item.id, now);
        return Outcome::NoEndpoint;
    };
    if !fetcher.url_allowed(&endpoint) {
        // Endpoint apontando para dentro: descoberta envenenada.
        return finish_failure(
            store,
            item,
            "endpoint recusado pelo anti-SSRF",
            false,
            now,
            now_unix,
        );
    }

    match fetcher
        .post_form(
            &endpoint,
            &[("source", &payload.source), ("target", &payload.target)],
        )
        .await
    {
        Ok(response) if (200..300).contains(&response.status) => {
            let _ = store.complete_queue_item(&item.id, now);
            Outcome::Sent
        }
        Ok(response) => {
            let retryable = response.status >= 500 || response.status == 429;
            finish_failure(
                store,
                item,
                &format!("endpoint respondeu {}", response.status),
                retryable,
                now,
                now_unix,
            )
        }
        Err(error) => finish_failure(
            store,
            item,
            &error.to_string(),
            error.is_retryable(),
            now,
            now_unix,
        ),
    }
}

/// Registra falha na fila: retry com backoff exponencial (1min, 2, 4, 8…)
/// até [`MAX_ATTEMPTS`], ou morte definitiva.
fn finish_failure(
    store: &SqliteStore,
    item: &QueueItem,
    error: &str,
    retryable: bool,
    now: &str,
    now_unix: i64,
) -> Outcome {
    if retryable && item.attempts < MAX_ATTEMPTS {
        let backoff = 60i64 << item.attempts.saturating_sub(1).min(6);
        let next = trama_storage_sqlite::rfc3339_from_unix(now_unix + backoff);
        let _ = store.fail_queue_item(&item.id, error, &next, false, now);
        Outcome::RetryScheduled(error.to_string())
    } else {
        let _ = store.fail_queue_item(&item.id, error, now, true, now);
        Outcome::Dead(error.to_string())
    }
}
