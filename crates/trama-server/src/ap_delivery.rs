//! Entrega ActivityPub de saída (ticket #9): fila, assinatura e POST.
//!
//! A fila é a mesma `federation_queue` do Webmention, com destino
//! `ap:{inbox}#{id-da-atividade}` — o fragmento torna o destino único por
//! atividade (dois `Accept` para a mesma inbox não se comem na dedup) e
//! continua agrupável pela inbox. O payload é a atividade JSON pronta,
//! montada pelo adapter (#8); aqui ela só ganha transporte assinado.
//!
//! Assinatura draft-cavage com a chave da operadora (`trama-identity`
//! assina o texto que o adapter monta): `(request-target) host date
//! digest`, digest SHA-256 do corpo exato. Sem chave carregada não há
//! entrega — item volta à fila sem gastar tentativa, nunca sai anônimo.
//!
//! Política de falha, declarada: 2xx conclui; **4xx definitivo (exceto
//! 429) e 3xx matam sem retry** — inbox que responde 404/410 sumiu, e
//! redirect não é seguido porque a assinatura cobre o caminho original;
//! 429, 5xx e erro de rede tentam de novo com backoff até 5 tentativas;
//! bloqueio anti-SSRF mata (inbox apontando para dentro não vai virar
//! público esperando).

use rand::rngs::OsRng;
use rand::RngCore;
use serde_json::Value;
use trama_adapter_activitypub::{
    base64_encode, build_signing_string, format_http_date, format_signature_header,
    sha256_digest_header, ApProfile,
};
use trama_core::ports::Signer;
use trama_core::{Protocol, UniversalEntry};
use trama_identity::ApSigner;
use trama_storage_sqlite::{QueueItem, QueueStatus, SqliteStore};
use url::Url;

use crate::fetch::{FetchError, GuardedFetcher};

/// Tentativas antes de uma entrega morrer de vez.
pub const MAX_ATTEMPTS: u32 = 5;

const ACTIVITY_ACCEPT: &str =
    "application/activity+json, application/ld+json; profile=\"https://www.w3.org/ns/activitystreams\"";

fn random_id(prefix: &str) -> String {
    let mut bytes = [0u8; 16];
    OsRng.fill_bytes(&mut bytes);
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("{prefix}-{hex}")
}

/// Destino de fila de uma entrega: inbox + atividade.
pub fn ap_destination(inbox_url: &str, activity_id: &str) -> String {
    format!("ap:{inbox_url}#{activity_id}")
}

fn parse_destination(destination: &str) -> Option<Url> {
    let rest = destination.strip_prefix("ap:")?;
    let inbox = rest.split('#').next()?;
    Url::parse(inbox).ok()
}

fn queue_item(
    entry_id: Option<String>,
    destination: String,
    activity: &Value,
    now: &str,
) -> QueueItem {
    QueueItem {
        id: random_id("ap"),
        entry_id,
        protocol: Protocol::ActivityPub,
        destination,
        payload_json: activity.to_string(),
        status: QueueStatus::Pending,
        attempts: 0,
        next_retry_at: now.to_string(),
        lease_until: None,
        lease_owner: None,
        last_error: None,
        created_at: now.to_string(),
        updated_at: now.to_string(),
    }
}

/// Enfileira a entrega de uma atividade de entrada (Create/Update/Delete/
/// Like/Announce já montada pelo adapter) para as seguidoras aceitas:
/// uma entrega por inbox, `sharedInbox` preferencial com dedup entre
/// seguidoras da mesma instância, ator bloqueado fora mesmo se a relação
/// de seguidora for antiga. Devolve os ids enfileirados.
pub fn enqueue_entry_delivery(
    store: &SqliteStore,
    entry: &UniversalEntry,
    activity: &Value,
    now: &str,
) -> Result<Vec<String>, String> {
    let activity_id = activity
        .get("id")
        .and_then(Value::as_str)
        .ok_or("atividade sem id não entra na fila")?;
    let followers = store
        .followers(Some("accepted"))
        .map_err(|error| error.to_string())?;
    let mut inboxes: Vec<String> = Vec::new();
    for follower in followers {
        if store.is_blocked(&follower.actor_uri).unwrap_or(false) {
            continue;
        }
        let inbox = follower
            .shared_inbox_url
            .clone()
            .unwrap_or_else(|| follower.inbox_url.clone());
        if !inboxes.contains(&inbox) {
            inboxes.push(inbox);
        }
    }
    let mut ids = Vec::new();
    for inbox in inboxes {
        let id = store
            .enqueue(&queue_item(
                Some(entry.id.clone()),
                ap_destination(&inbox, activity_id),
                activity,
                now,
            ))
            .map_err(|error| error.to_string())?;
        ids.push(id);
    }
    Ok(ids)
}

/// Enfileira um `Accept` (ou outra resposta pontual) para a inbox pessoal
/// de um ator. Sem entrada por trás: `entry_id` é `None` (migração 4).
pub fn enqueue_accept(
    store: &SqliteStore,
    inbox_url: &str,
    activity: &Value,
    now: &str,
) -> Result<String, String> {
    let activity_id = activity
        .get("id")
        .and_then(Value::as_str)
        .ok_or("atividade sem id não entra na fila")?;
    store
        .enqueue(&queue_item(
            None,
            ap_destination(inbox_url, activity_id),
            activity,
            now,
        ))
        .map_err(|error| error.to_string())
}

/// Cabeçalhos de assinatura de uma requisição de saída. Em POST, o
/// `digest` do corpo exato entra; em GET (fetch autorizado), assina-se
/// `(request-target) host date`, sem corpo para digerir.
pub async fn signed_headers(
    signer: &ApSigner,
    method: &str,
    url: &Url,
    body: Option<&[u8]>,
    now_unix: i64,
) -> Result<Vec<(String, String)>, String> {
    let date = format_http_date(now_unix);
    let host = host_header(url);
    let mut path = url.path().to_string();
    if let Some(query) = url.query() {
        path.push('?');
        path.push_str(query);
    }
    let digest = body.map(sha256_digest_header);
    let mut signed: Vec<String> = vec![
        "(request-target)".to_string(),
        "host".to_string(),
        "date".to_string(),
    ];
    if digest.is_some() {
        signed.push("digest".to_string());
    }
    let values = |name: &str| -> Option<String> {
        match name {
            "host" => Some(host.clone()),
            "date" => Some(date.clone()),
            "digest" => digest.clone(),
            _ => None,
        }
    };
    let signing = build_signing_string(method, &path, &signed, &values)
        .ok_or("não montei o texto de assinatura")?;
    let signature = signer
        .sign(
            signer.key_id(),
            trama_core::ports::SigningAlgorithm::RsaSha256,
            signing.as_bytes(),
        )
        .await
        .map_err(|error| error.to_string())?;
    let signed_refs: Vec<&str> = signed.iter().map(String::as_str).collect();
    let mut headers = vec![
        ("date".to_string(), date),
        (
            "signature".to_string(),
            format_signature_header(signer.key_id(), &signed_refs, &base64_encode(&signature)),
        ),
    ];
    if let Some(digest) = digest {
        headers.push(("digest".to_string(), digest));
    }
    Ok(headers)
}

/// `Host` como vai assinado: nome e porta quando ela é explícita e não é
/// a padrão do esquema — é o valor que o cliente HTTP manda de verdade e
/// que o servidor remoto confere. (Cuidado: `port_or_known_default()` da
/// crate `url` devolve a porta da URL quando ela existe; comparar com ele
/// é comparar a porta com ela mesma — foi o bug que a fixture pegou.)
fn host_header(url: &Url) -> String {
    let host = url.host_str().unwrap_or_default();
    let default = match url.scheme() {
        "http" | "ws" => 80,
        "https" | "wss" => 443,
        _ => 0,
    };
    match url.port() {
        Some(port) if port != default => format!("{host}:{port}"),
        _ => host.to_string(),
    }
}

/// GET de documento remoto (actor, objeto) com a guarda anti-SSRF e, se a
/// instância remota estiver em modo seguro (authorized fetch: 401/403 ao
/// anônimo) e houver chave carregada, **uma** nova tentativa assinada.
pub async fn fetch_remote_document(
    fetcher: &GuardedFetcher,
    signer: Option<&ApSigner>,
    url: &Url,
    now_unix: i64,
) -> Result<crate::fetch::FetchResponse, FetchError> {
    let response = fetcher.get_accept(url, ACTIVITY_ACCEPT).await?;
    if matches!(response.status, 401 | 403) {
        if let Some(signer) = signer {
            if let Ok(headers) = signed_headers(signer, "GET", url, None, now_unix).await {
                return fetcher
                    .get_with_headers(url, ACTIVITY_ACCEPT, &headers)
                    .await;
            }
        }
    }
    Ok(response)
}

/// O que aconteceu com um item processado, para log e teste.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApOutcome {
    /// Entrega aceita pela inbox remota (2xx).
    Delivered,
    /// Falha transitória: volta para a fila com backoff.
    RetryScheduled(String),
    /// Falha definitiva: item morto.
    Dead(String),
    /// Item devolvido sem gastar tentativa (protocolo de outro worker ou
    /// chave de assinatura não carregada).
    Released(String),
}

/// Processa as entregas ActivityPub vencidas da fila. Item de outro
/// protocolo é devolvido intacto; sem chave carregada, tudo é devolvido —
/// entrega anônima não existe.
pub async fn process_ap_due(
    store: &SqliteStore,
    fetcher: &GuardedFetcher,
    signer: Option<&ApSigner>,
    now: &str,
    now_unix: i64,
    owner: &str,
) -> Vec<(String, ApOutcome)> {
    let lease_until = trama_storage_sqlite::rfc3339_from_unix(now_unix + 120);
    let items = match store.claim_due(now, &lease_until, owner, 10) {
        Ok(items) => items,
        Err(_) => return Vec::new(),
    };
    let mut outcomes = Vec::new();
    for item in items {
        if item.protocol != Protocol::ActivityPub {
            let _ = store.release_queue_item(&item.id, now);
            continue;
        }
        let Some(signer) = signer else {
            let _ = store.release_queue_item(&item.id, now);
            outcomes.push((
                item.id.clone(),
                ApOutcome::Released("chave de assinatura não carregada".to_string()),
            ));
            continue;
        };
        let outcome = deliver(store, fetcher, signer, &item, now, now_unix).await;
        outcomes.push((item.id.clone(), outcome));
    }
    outcomes
}

async fn deliver(
    store: &SqliteStore,
    fetcher: &GuardedFetcher,
    signer: &ApSigner,
    item: &QueueItem,
    now: &str,
    now_unix: i64,
) -> ApOutcome {
    let Some(inbox) = parse_destination(&item.destination) else {
        return finish_failure(
            store,
            item,
            "destino de entrega inválido",
            false,
            now,
            now_unix,
        );
    };
    let body = item.payload_json.as_bytes();
    let headers = match signed_headers(signer, "POST", &inbox, Some(body), now_unix).await {
        Ok(headers) => headers,
        Err(error) => {
            return finish_failure(store, item, &error, false, now, now_unix);
        }
    };
    match fetcher.post_activity(&inbox, body, &headers).await {
        Ok(response) if (200..300).contains(&response.status) => {
            let _ = store.complete_queue_item(&item.id, now);
            ApOutcome::Delivered
        }
        Ok(response) => {
            let retryable = response.status == 429 || response.status >= 500;
            finish_failure(
                store,
                item,
                &format!("inbox respondeu {}", response.status),
                retryable,
                now,
                now_unix,
            )
        }
        Err(error) => {
            let retryable = error.is_retryable();
            finish_failure(store, item, &error.to_string(), retryable, now, now_unix)
        }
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
) -> ApOutcome {
    if retryable && item.attempts < MAX_ATTEMPTS {
        let backoff = 60i64 << item.attempts.saturating_sub(1).min(6);
        let next = trama_storage_sqlite::rfc3339_from_unix(now_unix + backoff);
        let _ = store.fail_queue_item(&item.id, error, &next, false, now);
        ApOutcome::RetryScheduled(error.to_string())
    } else {
        let _ = store.fail_queue_item(&item.id, error, now, true, now);
        ApOutcome::Dead(error.to_string())
    }
}

/// Perfil AP do perfil gravado — re-export para quem monta atividade fora
/// do servidor (CLI de entrega no binário).
pub fn profile_of(store: &SqliteStore) -> Option<ApProfile> {
    crate::activitypub::ap_profile_from_store(store)
}

#[cfg(test)]
mod tests {
    use super::*;
    use trama_adapter_activitypub::{parse_signature_header, verify_rsa_sha256};

    #[test]
    fn host_header_inclui_porta_nao_padrao() {
        let url = Url::parse("http://127.0.0.1:43707/inbox").unwrap();
        assert_eq!(host_header(&url), "127.0.0.1:43707");
        let padrao = Url::parse("https://mastodon.exemplo/inbox").unwrap();
        assert_eq!(host_header(&padrao), "mastodon.exemplo");
        let explicita_padrao = Url::parse("https://mastodon.exemplo:443/inbox").unwrap();
        assert_eq!(host_header(&explicita_padrao), "mastodon.exemplo");
    }

    #[tokio::test]
    async fn cabecalhos_assinados_verificam_com_a_publica() {
        let private = rsa::RsaPrivateKey::new(&mut rand::rngs::OsRng, 2048).unwrap();
        let signer = ApSigner::new(
            "https://lumen.pink/ap/actor#main-key".to_string(),
            private.clone(),
        )
        .unwrap();
        let url = Url::parse("http://127.0.0.1:9999/inbox").unwrap();
        let body = br#"{"type":"Create"}"#;
        let headers = signed_headers(&signer, "POST", &url, Some(body), 1_797_163_200)
            .await
            .unwrap();
        let get = |name: &str| {
            headers
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.clone())
        };
        let parsed = parse_signature_header(&get("signature").unwrap());
        let host = host_header(&url);
        let signing = build_signing_string("post", "/inbox", &parsed.headers, &|name: &str| {
            if name == "host" {
                Some(host.clone())
            } else {
                get(name)
            }
        })
        .unwrap();
        assert!(
            verify_rsa_sha256(
                signer.public_key_pem(),
                signing.as_bytes(),
                parsed.signature.as_deref().unwrap()
            ),
            "texto reconstruído: {signing}"
        );
    }
}
