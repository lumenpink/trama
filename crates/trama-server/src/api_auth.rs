//! A régua de autenticação e escopo das rotas de API (ticket #31,
//! SPEC-015): quem confere o `Authorization: Bearer` e o escopo da
//! operação, num lugar só, para token de qualquer origem — `api`
//! (CLI da operadora) e `indieauth` (consentimento, ticket #30)
//! moram no mesmo cofre e passam pela mesma porta.
//!
//! Até o #30, a única conferência de Bearer do servidor era a do
//! endpoint de verificação (`GET /auth/token`), que devolve os
//! escopos a servidores de recurso. Rota de API com operação ainda
//! não existe — criar post, enviar mídia e ler reações são fluxos
//! do painel, com sessão — então a conferência por operação nasce
//! aqui como guarda compartilhada, e a verificação passa a usar a
//! metade de autenticação dela: a régua é uma só também no código.
//! A primeira rota de API (Micropub, fatia futura) chama
//! [`authorize_api`] com o escopo da operação e opera sobre a
//! identidade devolvida.
//!
//! Respostas de erro no formato OAuth (RFC 6749 §5.2, RFC 6750 §3):
//! token ausente, malformado, desconhecido, revogado ou erro
//! interno é `401 {"error": "invalid_token"}` — um caso só, sem
//! distinguir o motivo, a postura anti-oráculo de todo o plano
//! IndieAuth; token válido sem o escopo da operação é
//! `403 {"error": "insufficient_scope", "scope": "<exigido>"}`, com
//! o `WWW-Authenticate` correspondente.

use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use trama_identity::ApiTokenInfo;

use crate::AppState;

/// Escopo de criar e editar posts (ADR-005).
pub const SCOPE_POST_WRITE: &str = "post:write";
/// Escopo de enviar mídia (ADR-005).
pub const SCOPE_MEDIA_UPLOAD: &str = "media:upload";
/// Escopo de ler as reações recebidas (ADR-005).
pub const SCOPE_REACTIONS_READ: &str = "reactions:read";
/// Escopo de empurrar reações de silo pelo backfeed (SPEC-032).
pub const SCOPE_REACTIONS_WRITE: &str = "reactions:write";

/// Extrai o token de um `Authorization: Bearer <token>`: esquema sem
/// caixa, token aparado e não vazio. Qualquer outro formato é
/// `None` — quem chama responde o 401 único, sem detalhar.
pub fn bearer_token(headers: &HeaderMap) -> Option<String> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| {
            let (scheme, token) = value.split_once(' ')?;
            scheme
                .eq_ignore_ascii_case("Bearer")
                .then(|| token.trim().to_string())
        })
        .filter(|token| !token.is_empty())
}

fn invalid_token() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        Json(serde_json::json!({ "error": "invalid_token" })),
    )
        .into_response()
}

/// Autentica o Bearer contra o cofre, pela mesma primitiva dos
/// tokens de API (`trama_identity::authenticate_api_token`, que
/// carimba o uso). Sucesso devolve a identidade do token — origem,
/// cliente e escopos; qualquer falha é o 401 único.
pub fn authenticate_bearer(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<ApiTokenInfo, Response> {
    let Some(token) = bearer_token(headers) else {
        return Err(invalid_token());
    };
    let now = trama_storage_sqlite::now_rfc3339();
    match trama_identity::authenticate_api_token(&state.store, &token, &now) {
        Ok(Some(info)) => Ok(info),
        _ => Err(invalid_token()),
    }
}

/// Confere o escopo da operação sobre um token já autenticado.
/// Sem o escopo: `403 insufficient_scope`, com o `WWW-Authenticate`
/// do RFC 6750 §3 nomeando o escopo exigido.
pub fn require_scope(info: &ApiTokenInfo, required: &str) -> Result<(), Response> {
    if info.scopes.iter().any(|scope| scope == required) {
        return Ok(());
    }
    Err((
        StatusCode::FORBIDDEN,
        [(
            header::WWW_AUTHENTICATE,
            format!("Bearer error=\"insufficient_scope\", scope=\"{required}\""),
        )],
        Json(serde_json::json!({
            "error": "insufficient_scope",
            "scope": required,
        })),
    )
        .into_response())
}

/// A régua completa de uma operação de API: autentica o Bearer e
/// confere o escopo. É a chamada que um handler de API faz antes de
/// operar; o `Ok` entrega a identidade do token para o handler.
pub fn authorize_api(
    state: &AppState,
    headers: &HeaderMap,
    required_scope: &str,
) -> Result<ApiTokenInfo, Response> {
    let info = authenticate_bearer(state, headers)?;
    require_scope(&info, required_scope).map(|()| info)
}
