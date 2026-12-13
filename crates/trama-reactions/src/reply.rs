//! Reply routing (SPEC-008): responder a uma reação sai **só** pela
//! rede de origem dela.
//!
//! A regra é da Lumen e é a alternativa rejeitada do ADR-004 ao
//! contrário: nada de ponte bidirecional automática, nada de responder
//! no Mastodon uma menção que chegou por Webmention. [`route_reply`] é
//! a decisão pura; [`enqueue_reply`] enfileira **um** item na
//! `federation_queue`, no formato que os workers do servidor já
//! consomem (`webmention-out:{source}` do #7, `ap:{inbox}#{activity}`
//! do #9) — os dois formatos são o contrato da fila.
//!
//! Protocolo sem adapter de saída (Nostr, ATProto, twtxt, garden)
//! devolve `None`: sem canal, sem improviso, sem cair na rede vizinha.

use serde_json::{json, Value};
use trama_adapter_activitypub::{entry_activity, ApProfile};
use trama_adapter_indieweb::JoajuRenderer;
use trama_core::{Protocol, UniversalEntry, UniversalReaction};
use trama_storage_sqlite::{QueueItem, QueueStatus, SqliteStore};

use crate::random_id;

/// O canal exclusivo de resposta de uma reação.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplyRoute {
    /// Webmention para a página de origem da menção.
    Webmention { target_url: String },
    /// Entrega ActivityPub para a inbox pessoal do ator de origem.
    /// `inbox_url` é `None` quando quem decidiu não consultou o cache
    /// de atores — a decisão de canal é a mesma.
    ActivityPub {
        actor_uri: String,
        inbox_url: Option<String>,
    },
    /// Sem canal: protocolo sem adapter de saída, ou reação sem ator
    /// endereçável. Responder aqui exigiria cruzar rede — não faz.
    None,
}

/// Decisão pura de rota: só olha a reação (e a inbox AP já resolvida,
/// quando quem chama a tem). Não toca banco nem fila.
pub fn route_reply(reaction: &UniversalReaction, ap_inbox: Option<&str>) -> ReplyRoute {
    match reaction.protocol {
        Protocol::IndieWeb => ReplyRoute::Webmention {
            target_url: reaction.external_id.clone(),
        },
        Protocol::ActivityPub => match reaction.actor.native_id.as_deref() {
            Some(actor_uri) => ReplyRoute::ActivityPub {
                actor_uri: actor_uri.to_string(),
                inbox_url: ap_inbox.map(str::to_string),
            },
            None => ReplyRoute::None,
        },
        _ => ReplyRoute::None,
    }
}

/// O que [`enqueue_reply`] enfileirou — ou por que não enfileirou nada.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplyEnqueue {
    Webmention {
        queue_id: String,
        target_url: String,
    },
    ActivityPub {
        queue_id: String,
        inbox_url: String,
    },
    /// Sem rota, alvo bloqueado, ator sem inbox conhecida ou entrada
    /// que não federa: nada foi enfileirado, em nenhuma rede.
    NotRouted,
}

/// Enfileira a resposta (`reply_entry`, entrada local já gravada) para
/// a reação de origem, pelo canal exclusivo dela. Devolve o id do item
/// da fila para quem chamou acompanhar a entrega pelos workers
/// existentes.
pub fn enqueue_reply(
    store: &SqliteStore,
    reaction: &UniversalReaction,
    reply_entry: &UniversalEntry,
    now: &str,
) -> Result<ReplyEnqueue, String> {
    match reaction.protocol {
        Protocol::IndieWeb => {
            let target_url = reaction.external_id.clone();
            if store.is_blocked(&target_url).map_err(err)? {
                return Ok(ReplyEnqueue::NotRouted);
            }
            // Mesmo payload e mesmo destino do enqueue_outbound do #7:
            // o worker de webmention do servidor processa sem saber
            // que a saída nasceu de uma resposta roteada.
            let payload = json!({
                "kind": "outbound",
                "source": reply_entry.canonical_url,
                "target": target_url,
            });
            let queue_id = store
                .enqueue(&QueueItem {
                    id: random_id("wm"),
                    entry_id: Some(reply_entry.id.clone()),
                    protocol: Protocol::IndieWeb,
                    destination: format!("webmention-out:{target_url}"),
                    payload_json: payload.to_string(),
                    status: QueueStatus::Pending,
                    attempts: 0,
                    next_retry_at: now.to_string(),
                    lease_until: None,
                    lease_owner: None,
                    last_error: None,
                    created_at: now.to_string(),
                    updated_at: now.to_string(),
                })
                .map_err(err)?;
            Ok(ReplyEnqueue::Webmention {
                queue_id,
                target_url,
            })
        }
        Protocol::ActivityPub => {
            let Some(actor_uri) = reaction.actor.native_id.as_deref() else {
                return Ok(ReplyEnqueue::NotRouted);
            };
            if store.is_blocked(actor_uri).map_err(err)? {
                return Ok(ReplyEnqueue::NotRouted);
            }
            // Resposta é conversa com a pessoa: inbox pessoal dela,
            // não a sharedInbox da instância.
            let Some(remote) = store.remote_actor(actor_uri).map_err(err)? else {
                return Ok(ReplyEnqueue::NotRouted);
            };
            let Some(profile) = ap_profile_from_store(store) else {
                return Ok(ReplyEnqueue::NotRouted);
            };
            let Some(activity) =
                entry_activity(&profile, reply_entry, &JoajuRenderer).map_err(err)?
            else {
                return Ok(ReplyEnqueue::NotRouted);
            };
            let Some(activity_id) = activity.get("id").and_then(Value::as_str) else {
                return Ok(ReplyEnqueue::NotRouted);
            };
            let inbox_url = remote.inbox_url.clone();
            let queue_id = store
                .enqueue(&QueueItem {
                    id: random_id("ap"),
                    entry_id: Some(reply_entry.id.clone()),
                    protocol: Protocol::ActivityPub,
                    destination: format!("ap:{inbox_url}#{activity_id}"),
                    payload_json: activity.to_string(),
                    status: QueueStatus::Pending,
                    attempts: 0,
                    next_retry_at: now.to_string(),
                    lease_until: None,
                    lease_owner: None,
                    last_error: None,
                    created_at: now.to_string(),
                    updated_at: now.to_string(),
                })
                .map_err(err)?;
            Ok(ReplyEnqueue::ActivityPub {
                queue_id,
                inbox_url,
            })
        }
        _ => Ok(ReplyEnqueue::NotRouted),
    }
}

fn err<E: std::fmt::Display>(error: E) -> String {
    error.to_string()
}

/// Perfil AP a partir do perfil gravado — a mesma montagem que o
/// servidor faz (lá ela mora no módulo de rotas; aqui é replicada
/// porque a dependência é ao contrário: o servidor consome esta
/// crate, não o contrário).
fn ap_profile_from_store(store: &SqliteStore) -> Option<ApProfile> {
    let profile = store.actor_profile().ok()??;
    let strings = |key: &str| -> Vec<String> {
        profile
            .extensions
            .get(key)
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    };
    Some(ApProfile {
        handle: profile.handle,
        display_name: profile.display_name,
        summary: profile.summary,
        avatar_url: profile.avatar_url,
        header_url: profile
            .extensions
            .get("header_url")
            .and_then(Value::as_str)
            .map(str::to_string),
        base_url: profile.base_url,
        actor_uri: profile.ap_actor_uri,
        public_key_pem: profile.ap_public_key_pem,
        key_id: profile.ap_key_id,
        rel_me: strings("rel_me"),
        also_known_as: strings("also_known_as"),
        manually_approves_followers: profile
            .extensions
            .get("manually_approves_followers")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}
