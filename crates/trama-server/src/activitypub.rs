//! Rotas ActivityPub de leitura (ticket #8): WebFinger, actor, outbox,
//! coleções e NodeInfo. Inbox/entrega/assinaturas são o #9.
//!
//! Content negotiation: `Accept` contendo `application/activity+json` ou
//! `application/ld+json` recebe JSON-LD; qualquer outra coisa (navegador,
//! `*/*`) recebe a face HTML. Valores `q` do Accept são ignorados nesta
//! fatia — instância do Fediverso manda o tipo explícito, navegador manda
//! `text/html` primeiro; se um cliente real confundir isso, refina-se com
//! evidência, não com especulação.

use std::sync::Arc;

use axum::extract::{Extension, Query};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json, Redirect, Response};
use serde::Deserialize;
use serde_json::Value;
use trama_adapter_activitypub::{
    actor_document, entry_activity, followers_document, following_document, nodeinfo_discovery,
    nodeinfo_document, outbox_document, outbox_page_document, webfinger_document, ApProfile,
};
use trama_adapter_indieweb::JoajuRenderer;

use crate::{not_found, unavailable, AppState};

/// Tamanho da página da outbox. Vinte é o passo que o ecossistema espera
/// sem transformar a primeira página num despejo do arquivo inteiro.
pub(crate) const OUTBOX_PAGE_SIZE: u64 = 20;

/// Visibilidades que a outbox pública lista; `bookmark` fica fora porque
/// não tem atividade AP (decisão do adapter).
const OUTBOX_VISIBILITIES: &[&str] = &["public", "unlisted"];
const OUTBOX_EXCLUDED_TYPES: &[&str] = &["bookmark"];

/// Monta o perfil AP a partir do `actor_profile` do storage. Contas
/// vinculadas e afins moram em `extensions` até o cliente (#11) ter tela
/// para elas; ausência é lista vazia, nunca erro.
pub(crate) fn ap_profile(state: &AppState) -> Option<ApProfile> {
    ap_profile_from_store(&state.store)
}

/// O mesmo perfil, direto do banco — quem monta atividade fora de uma
/// requisição (entrega, CLI) usa este caminho.
pub(crate) fn ap_profile_from_store(store: &crate::SqliteStore) -> Option<ApProfile> {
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

/// O cliente quer ActivityPub? Ver nota de negotiation no topo do módulo.
pub(crate) fn wants_activitypub(headers: &HeaderMap) -> bool {
    headers
        .get(header::ACCEPT)
        .and_then(|value| value.to_str().ok())
        .map(|accept| {
            let accept = accept.to_ascii_lowercase();
            accept.contains("application/activity+json") || accept.contains("application/ld+json")
        })
        .unwrap_or(false)
}

fn ap_json(document: Value) -> Response {
    (
        [
            (
                header::CONTENT_TYPE,
                "application/activity+json; charset=utf-8".to_string(),
            ),
            (header::VARY, "Accept".to_string()),
        ],
        Json(document),
    )
        .into_response()
}

#[derive(Debug, Deserialize)]
pub(crate) struct WebfingerQuery {
    resource: Option<String>,
}

pub(crate) async fn webfinger(
    Extension(state): Extension<Arc<AppState>>,
    Query(query): Query<WebfingerQuery>,
) -> Response {
    let Some(profile) = ap_profile(&state) else {
        return unavailable();
    };
    let Some(resource) = query.resource.as_deref() else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "parâmetro resource é obrigatório" })),
        )
            .into_response();
    };
    match webfinger_document(&profile, resource) {
        Some(document) => (
            [(
                header::CONTENT_TYPE,
                "application/jrd+json; charset=utf-8".to_string(),
            )],
            Json(document),
        )
            .into_response(),
        // Recurso de outra pessoa/domínio: 404, sem confirmar nem negar
        // mais nada sobre esta instância.
        None => not_found().await,
    }
}

/// `GET /ap/actor`: JSON-LD para o Fediverso, página da operadora para
/// navegador (redirect para a raiz, onde mora o h-card).
pub(crate) async fn actor(
    Extension(state): Extension<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    let Some(profile) = ap_profile(&state) else {
        return unavailable();
    };
    if wants_activitypub(&headers) {
        ap_json(actor_document(&profile))
    } else {
        Redirect::temporary("/").into_response()
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct OutboxQuery {
    page: Option<String>,
}

pub(crate) async fn outbox(
    Extension(state): Extension<Arc<AppState>>,
    Query(query): Query<OutboxQuery>,
) -> Response {
    let Some(profile) = ap_profile(&state) else {
        return unavailable();
    };
    let total = state
        .store
        .count_entries_by_visibility(OUTBOX_VISIBILITIES, OUTBOX_EXCLUDED_TYPES)
        .unwrap_or(0);

    let Some(page_raw) = query.page.as_deref() else {
        return ap_json(outbox_document(&profile, total));
    };
    let total_pages = total.div_ceil(OUTBOX_PAGE_SIZE).max(1);
    let page = if page_raw == "last" {
        total_pages
    } else {
        match page_raw.parse::<u64>() {
            Ok(page) if page >= 1 => page,
            _ => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({ "error": "page deve ser inteiro >= 1 ou last" })),
                )
                    .into_response()
            }
        }
    };
    if page > total_pages {
        return not_found().await;
    }
    let offset = (page - 1) * OUTBOX_PAGE_SIZE;
    let entries = state
        .store
        .entries_by_visibility(
            OUTBOX_VISIBILITIES,
            OUTBOX_EXCLUDED_TYPES,
            OUTBOX_PAGE_SIZE as u32,
            offset as u32,
        )
        .unwrap_or_default();
    let activities: Vec<Value> = entries
        .iter()
        .filter_map(|entry| {
            entry_activity(&profile, entry, &JoajuRenderer)
                .ok()
                .flatten()
        })
        .collect();
    ap_json(outbox_page_document(
        &profile,
        activities,
        page,
        OUTBOX_PAGE_SIZE,
        total,
    ))
}

pub(crate) async fn followers(Extension(state): Extension<Arc<AppState>>) -> Response {
    let Some(profile) = ap_profile(&state) else {
        return unavailable();
    };
    let total = state
        .store
        .followers(Some("accepted"))
        .map(|followers| followers.len() as u64)
        .unwrap_or(0);
    ap_json(followers_document(&profile, total))
}

pub(crate) async fn following(Extension(state): Extension<Arc<AppState>>) -> Response {
    let Some(profile) = ap_profile(&state) else {
        return unavailable();
    };
    // Ainda não há tabela de seguindo: contagem honesta é zero até o
    // cliente/inbox (#9/#11) modelar seguir remotos.
    ap_json(following_document(&profile, 0))
}

pub(crate) async fn nodeinfo_wellknown(Extension(state): Extension<Arc<AppState>>) -> Response {
    let Some(profile) = ap_profile(&state) else {
        return unavailable();
    };
    (
        [(
            header::CONTENT_TYPE,
            "application/json; charset=utf-8".to_string(),
        )],
        Json(nodeinfo_discovery(&profile)),
    )
        .into_response()
}

pub(crate) async fn nodeinfo_document_route(
    Extension(state): Extension<Arc<AppState>>,
) -> Response {
    let Some(profile) = ap_profile(&state) else {
        return unavailable();
    };
    let local_posts = state
        .store
        .count_entries_by_visibility(OUTBOX_VISIBILITIES, &[])
        .unwrap_or(0);
    (
        [(
            header::CONTENT_TYPE,
            "application/json; profile=\"http://nodeinfo.diaspora.software/ns/schema/2.1#\"; charset=utf-8"
                .to_string(),
        )],
        Json(nodeinfo_document(
            &profile,
            env!("CARGO_PKG_VERSION"),
            local_posts,
            1,
        )),
    )
        .into_response()
}
