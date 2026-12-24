//! `POST /backfeed` — a porta de ingestão de reações de silo
//! (ticket #77, SPEC-032, desenho do #73/D1–D5).
//!
//! Quem empurra é um **coletor externo** que lê as reações nos
//! silos com as credenciais dele e as entrega normalizadas; o
//! Trama não guarda credencial de silo nem chama API de silo.
//! A régua é a das rotas de API (`api_auth`): Bearer do cofre
//! do tenant com o escopo `reactions:write` — a store é por
//! tenant, então token de outro tenant nem autentica aqui.
//!
//! A reação mora na tabela `reactions` com o protocolo em
//! texto `backfeed:<fonte>`: a chave `(protocol, external_id)`
//! é a (tenant, silo, id externo) da D2. Like nasce público;
//! comentário nasce **retido** (`held`) até a operadora aprovar
//! na caixa de reações. Edição guarda a versão anterior;
//! remoção é soft delete; reenvio de removida restaura.

use std::sync::Arc;

use axum::extract::Extension;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use rand::rngs::OsRng;
use rand::RngCore;
use serde::Deserialize;
use trama_core::{ReactionActor, ReactionType, UniversalReaction};

use crate::api_auth::{authorize_api, SCOPE_REACTIONS_WRITE};
use crate::AppState;

/// Teto de caracteres do conteúdo de uma reação — o mesmo do
/// ingestor central (ADR-004).
const MAX_CONTENT_CHARS: usize = 10_000;

#[derive(Debug, Deserialize)]
pub struct BackfeedPayload {
    alvo: String,
    fonte: String,
    #[serde(default)]
    tipo: Option<String>,
    #[serde(default)]
    autor: Option<BackfeedAuthor>,
    #[serde(default)]
    conteudo: Option<String>,
    #[serde(default)]
    publicado_em: Option<String>,
    id_externo: String,
    #[serde(default)]
    url_origem: Option<String>,
    #[serde(default)]
    removida: bool,
}

#[derive(Debug, Deserialize)]
pub struct BackfeedAuthor {
    nome: String,
    url: String,
    #[serde(default)]
    foto: Option<String>,
}

fn backfeed_error(status: StatusCode, error: &str, description: &str) -> Response {
    (
        status,
        Json(serde_json::json!({
            "error": error,
            "error_description": description,
        })),
    )
        .into_response()
}

fn invalid_request(description: &str) -> Response {
    backfeed_error(StatusCode::BAD_REQUEST, "invalid_request", description)
}

fn not_found(description: &str) -> Response {
    backfeed_error(StatusCode::NOT_FOUND, "not_found", description)
}

fn server_error() -> Response {
    backfeed_error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "server_error",
        "falha ao gravar a reação",
    )
}

fn resultado(status: StatusCode, outcome: &str, id: &str) -> Response {
    (
        status,
        Json(serde_json::json!({ "status": outcome, "id": id })),
    )
        .into_response()
}

fn http_url(value: &str) -> Option<&str> {
    let value = value.trim();
    let lower = value.to_ascii_lowercase();
    (lower.starts_with("https://") || lower.starts_with("http://")).then_some(value)
}

fn escape_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
    out
}

fn escape_attr(text: &str) -> String {
    escape_text(text)
}

fn random_id(prefix: &str) -> String {
    let mut bytes = [0u8; 16];
    OsRng.fill_bytes(&mut bytes);
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("{prefix}-{hex}")
}

/// O conteúdo gravado de um comentário: o texto como parágrafo
/// escapado e, no fim, o link de origem (D3) — pro permalink da
/// reação no silo quando ele existe, senão pro post no silo.
/// Os dois campos são imutáveis por reação, então o rodapé é
/// estável entre edições e o histórico de versões compara só
/// o que o silo mudou.
fn comment_content_html(texto: &str, url_origem: Option<&str>, alvo: &str) -> String {
    let origem = url_origem.unwrap_or(alvo);
    let html = format!(
        "<p>{}</p>\n<p><a href=\"{}\">comentário original</a></p>",
        escape_text(texto.trim()),
        escape_attr(origem),
    );
    let clean = trama_adapter_indieweb::sanitize_html(&html);
    clean.chars().take(MAX_CONTENT_CHARS).collect()
}

pub async fn backfeed_submit(
    Extension(state): Extension<Arc<AppState>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    if let Err(response) = authorize_api(&state, &headers, SCOPE_REACTIONS_WRITE) {
        return response;
    }
    let payload: BackfeedPayload = match serde_json::from_str(&body) {
        Ok(payload) => payload,
        Err(error) => {
            return invalid_request(&format!("corpo não é o JSON do contrato: {error}"));
        }
    };

    // A fonte compõe o protocolo gravado (`backfeed:<fonte>`):
    // nome de silo fechado, sem espaço nem separador.
    let fonte = payload.fonte.trim();
    if fonte.is_empty()
        || !fonte
            .chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-' || ch == '_')
    {
        return invalid_request("fonte inválida: nome do silo em [a-z0-9_-]+");
    }
    let protocol_text = format!("backfeed:{fonte}");

    let id_externo = payload.id_externo.trim();
    if id_externo.is_empty() {
        return invalid_request("id_externo vazio");
    }

    let Some(alvo) = http_url(&payload.alvo) else {
        return invalid_request("alvo não é uma URL http(s)");
    };
    let entry_id = match state.store.entry_id_by_syndication_url(alvo) {
        Ok(Some(entry_id)) => entry_id,
        Ok(None) => return not_found("alvo sem entrada local neste tenant"),
        Err(_) => return server_error(),
    };

    let now = trama_storage_sqlite::now_rfc3339();
    let existing = match state.store.backfeed_reaction(&protocol_text, id_externo) {
        Ok(existing) => existing,
        Err(_) => return server_error(),
    };

    // Sinalização de remoção (D2): soft delete, registro mantido.
    if payload.removida {
        let Some(record) = existing else {
            return not_found("remoção de reação desconhecida neste tenant");
        };
        if record.is_tombstoned() {
            return resultado(StatusCode::OK, "noop", &record.reaction.id);
        }
        return match state
            .store
            .delete_reaction_text(&protocol_text, id_externo, &now)
        {
            Ok(true) => resultado(StatusCode::OK, "removed", &record.reaction.id),
            Ok(false) => resultado(StatusCode::OK, "noop", &record.reaction.id),
            Err(_) => server_error(),
        };
    }

    let reaction_type = match payload.tipo.as_deref().map(str::trim) {
        Some("like") => ReactionType::Like,
        Some("comment") => ReactionType::Reply,
        _ => return invalid_request("tipo fora da v1: use like ou comment"),
    };
    let Some(autor) = payload.autor.as_ref() else {
        return invalid_request("autor ausente: o perfil do silo é obrigatório");
    };
    let nome = autor.nome.trim();
    if nome.is_empty() {
        return invalid_request("autor.nome vazio");
    }
    let Some(autor_url) = http_url(&autor.url) else {
        return invalid_request("autor.url não é uma URL http(s)");
    };
    let foto = match autor
        .foto
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(value) => match http_url(value) {
            Some(url) => Some(url.to_string()),
            None => return invalid_request("autor.foto não é uma URL http(s)"),
        },
        None => None,
    };
    let Some(publicado_em) = payload
        .publicado_em
        .as_deref()
        .map(str::trim)
        .filter(|value| trama_storage_sqlite::unix_from_rfc3339(value).is_some())
    else {
        return invalid_request("publicado_em ausente ou não é RFC 3339");
    };
    let url_origem = match payload.url_origem.as_deref() {
        Some(value) => match http_url(value) {
            Some(url) => Some(url),
            None => return invalid_request("url_origem não é uma URL http(s)"),
        },
        None => None,
    };
    let content_html = match reaction_type {
        ReactionType::Like => None,
        _ => {
            let Some(texto) = payload
                .conteudo
                .as_deref()
                .map(str::trim)
                .filter(|texto| !texto.is_empty())
            else {
                return invalid_request("comment sem conteudo");
            };
            Some(comment_content_html(texto, url_origem, alvo))
        }
    };

    // Ator canônico (SPEC-034): a foto que o payload não traz é
    // a que o ator já tem — reenvio sem foto não apaga a que
    // existe. Nome e foto novos, quando vêm, propagam pra
    // todas as reações do ator depois da gravação.
    let known_avatar = match state.store.backfeed_actor_state(&protocol_text, autor_url) {
        Ok(actor_state) => actor_state.and_then(|known| known.avatar_url),
        Err(_) => return server_error(),
    };
    let avatar_url = foto.or(known_avatar);

    let actor = ReactionActor {
        native_id: Some(autor_url.to_string()),
        name: Some(nome.to_string()),
        handle: None,
        profile_url: Some(autor_url.to_string()),
        avatar_url: avatar_url.clone(),
    };

    match existing {
        None => {
            let reaction = UniversalReaction {
                id: random_id("reacao"),
                entry_id,
                protocol: trama_core::Protocol::Local,
                external_id: id_externo.to_string(),
                reaction_type,
                actor,
                content_html,
                parent_reaction_id: None,
                created_at: publicado_em.to_string(),
                ingested_at: now,
            };
            // Comentário nasce retido na moderação; like, público.
            let held = reaction_type == ReactionType::Reply;
            match state
                .store
                .insert_reaction_text(&protocol_text, &reaction, Some(&body), held)
            {
                Ok(()) => {
                    if state
                        .store
                        .propagate_backfeed_actor(
                            &protocol_text,
                            autor_url,
                            Some(nome),
                            Some(autor_url),
                            avatar_url.as_deref(),
                        )
                        .is_err()
                    {
                        return server_error();
                    }
                    resultado(StatusCode::CREATED, "stored", &reaction.id)
                }
                Err(_) => server_error(),
            }
        }
        Some(record) => {
            let atual = &record.reaction;
            let mudou = atual.content_html != content_html
                || atual.reaction_type != reaction_type
                || atual.actor.name.as_deref() != Some(nome)
                || atual.actor.profile_url.as_deref() != Some(autor_url)
                || atual.actor.avatar_url.as_deref() != avatar_url.as_deref();
            let reaction = UniversalReaction {
                id: atual.id.clone(),
                entry_id: atual.entry_id.clone(),
                protocol: trama_core::Protocol::Local,
                external_id: id_externo.to_string(),
                reaction_type,
                actor,
                content_html,
                parent_reaction_id: atual.parent_reaction_id.clone(),
                created_at: atual.created_at.clone(),
                ingested_at: now.clone(),
            };
            if record.is_tombstoned() {
                // O silo desfez a remoção: restaura, e edita se o
                // conteúdo mudou — a versão anterior é a que
                // estava exibida antes da remoção.
                if atual.content_html != reaction.content_html
                    && state
                        .store
                        .push_reaction_version(&atual.id, atual.content_html.as_deref(), &now)
                        .is_err()
                {
                    return server_error();
                }
                if state
                    .store
                    .update_reaction_text(&protocol_text, &reaction, Some(&body))
                    .is_err()
                {
                    return server_error();
                }
                if state
                    .store
                    .propagate_backfeed_actor(
                        &protocol_text,
                        autor_url,
                        Some(nome),
                        Some(autor_url),
                        avatar_url.as_deref(),
                    )
                    .is_err()
                {
                    return server_error();
                }
                return match state
                    .store
                    .restore_reaction_text(&protocol_text, id_externo)
                {
                    Ok(_) => resultado(StatusCode::OK, "restored", &atual.id),
                    Err(_) => server_error(),
                };
            }
            if !mudou {
                return resultado(StatusCode::OK, "noop", &atual.id);
            }
            // Edição (D2): a versão anterior entra no histórico
            // antes da troca. A retenção não muda — editar não
            // aprova nem devolve pra fila.
            if atual.content_html != reaction.content_html
                && state
                    .store
                    .push_reaction_version(&atual.id, atual.content_html.as_deref(), &now)
                    .is_err()
            {
                return server_error();
            }
            match state
                .store
                .update_reaction_text(&protocol_text, &reaction, Some(&body))
            {
                Ok(()) => {
                    if state
                        .store
                        .propagate_backfeed_actor(
                            &protocol_text,
                            autor_url,
                            Some(nome),
                            Some(autor_url),
                            avatar_url.as_deref(),
                        )
                        .is_err()
                    {
                        return server_error();
                    }
                    resultado(StatusCode::OK, "updated", &atual.id)
                }
                Err(_) => server_error(),
            }
        }
    }
}
