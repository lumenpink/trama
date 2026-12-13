//! Servidor web do Trama (ticket #6): a face pública IndieWeb de verdade.
//!
//! Rotas desta fatia: `GET /` (h-card + stream), `GET /{colecao}/{slug}`
//! (página canônica h-entry com reações), `GET /feed.xml`, `GET /feed.json`
//! e `GET /healthz`. Sem autenticação/compositor (#11), sem webmention
//! (#7), sem ActivityPub (#8): cada um entra no seu ticket, sobre esta base.
//!
//! O servidor lê o banco próprio a cada requisição (perfil, entradas,
//! reações) e traduz com o adapter IndieWeb. Nada aqui deforma o objeto
//! genérico de post: tradução é só de saída.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use trama_adapter_indieweb::{
    atom_feed, json_feed, render_entry_page, render_home, JoajuRenderer, OperatorProfile,
};
use trama_storage_sqlite::SqliteStore;

/// Estado compartilhado: o banco é a fonte da verdade.
#[derive(Clone)]
pub struct AppState {
    pub store: SqliteStore,
}

/// Monta o roteador da face pública.
pub fn router(store: SqliteStore) -> Router {
    Router::new()
        .route("/", get(home))
        .route("/feed.xml", get(feed_atom))
        .route("/feed.json", get(feed_json))
        .route("/healthz", get(healthz))
        .route("/{collection}/{slug}", get(entry_page))
        .fallback(not_found)
        .with_state(Arc::new(AppState { store }))
}

fn operator_profile(store: &SqliteStore) -> Option<OperatorProfile> {
    let profile = store.actor_profile().ok()??;
    // Contas vinculadas moram em extensions.rel_me quando existirem; o
    // setup ainda não as grava, então a lista nasce vazia sem quebrar nada.
    let rel_me = profile
        .extensions
        .get("rel_me")
        .and_then(|value| value.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    Some(OperatorProfile {
        handle: profile.handle,
        display_name: profile.display_name,
        summary: profile.summary,
        avatar_url: profile.avatar_url,
        base_url: profile.base_url,
        rel_me,
    })
}

fn unavailable() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Html("<!DOCTYPE html><html lang=\"pt-BR\"><body><h1>Trama ainda não configurado</h1><p>Rode o setup de identidade primeiro.</p></body></html>"),
    )
        .into_response()
}

async fn healthz() -> &'static str {
    "ok\n"
}

async fn home(State(state): State<Arc<AppState>>) -> Response {
    let Some(profile) = operator_profile(&state.store) else {
        return unavailable();
    };
    // Stream generoso; a filtragem por visibilidade é do adapter.
    let entries = state.store.recent_entries(50).unwrap_or_default();
    Html(render_home(&profile, &entries, &JoajuRenderer)).into_response()
}

async fn entry_page(
    State(state): State<Arc<AppState>>,
    Path((_collection, slug)): Path<(String, String)>,
) -> Response {
    let Some(profile) = operator_profile(&state.store) else {
        return unavailable();
    };
    // Slug é único no banco; a coleção é apresentação. Entrada privada ou
    // inexistente responde o mesmo 404, sem vazar existência.
    let entry = state.store.entry_by_slug(&slug).ok().flatten();
    let Some(entry) = entry else {
        return not_found().await;
    };
    let reactions = state
        .store
        .reactions_for_entry(&entry.id)
        .unwrap_or_default();
    match render_entry_page(&profile, &entry, &reactions, &JoajuRenderer) {
        Some(html) => Html(html).into_response(),
        None => not_found().await,
    }
}

async fn feed_atom(State(state): State<Arc<AppState>>) -> Response {
    let Some(profile) = operator_profile(&state.store) else {
        return unavailable();
    };
    let entries = state.store.recent_entries(50).unwrap_or_default();
    (
        [(header::CONTENT_TYPE, "application/atom+xml; charset=utf-8")],
        atom_feed(&profile, &entries, &JoajuRenderer),
    )
        .into_response()
}

async fn feed_json(State(state): State<Arc<AppState>>) -> Response {
    let Some(profile) = operator_profile(&state.store) else {
        return unavailable();
    };
    let entries = state.store.recent_entries(50).unwrap_or_default();
    (
        [(header::CONTENT_TYPE, "application/feed+json; charset=utf-8")],
        json_feed(&profile, &entries, &JoajuRenderer),
    )
        .into_response()
}

async fn not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        Html("<!DOCTYPE html><html lang=\"pt-BR\"><body><h1>Não encontrado</h1></body></html>"),
    )
        .into_response()
}
