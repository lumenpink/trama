//! Descoberta e metadata IndieAuth (ticket #28, SPEC-012).
//!
//! Esta fatia só anuncia e descreve: os fluxos do authorization
//! endpoint e do token endpoint são dos tickets #29 e #30. As URLs
//! anunciadas vêm das constantes do adapter IndieWeb — a mesma fonte
//! das tags `<link>` do HTML — então header, HTML e metadata nunca
//! divergem.

use std::sync::Arc;

use axum::extract::State;
use axum::response::{IntoResponse, Json, Response};
use trama_adapter_indieweb::{authorization_endpoint_url, token_endpoint_url, OperatorProfile};

use crate::{operator_profile, unavailable, AppState};

/// Vocabulário de escopos dos tokens do Trama: formato `recurso:ação`
/// da `trama-identity`, lista canônica do ADR-005. É a mesma lista
/// que o token endpoint (#30) vai conferir na emissão.
pub(crate) const SUPPORTED_SCOPES: [&str; 3] = ["post:write", "media:upload", "reactions:read"];

fn base(profile: &OperatorProfile) -> &str {
    profile.base_url.trim_end_matches('/')
}

/// Os dois anúncios IndieAuth como link-values de `Link` header,
/// prontos para juntar ao do webmention num único header da home
/// (RFC 8288: vários link-values separados por vírgula). Um header
/// só, não três: na resposta do axum, tupla repetida de header
/// sobrescreve em vez de somar — descoberto no teste do #28.
pub(crate) fn discovery_link_values(profile: &OperatorProfile) -> String {
    format!(
        "<{}>; rel=\"authorization_endpoint\", <{}>; rel=\"token_endpoint\"",
        authorization_endpoint_url(&profile.base_url),
        token_endpoint_url(&profile.base_url)
    )
}

/// Documento de metadata RFC 8414 da instância, montado do perfil.
pub(crate) fn authorization_server_metadata(profile: &OperatorProfile) -> serde_json::Value {
    serde_json::json!({
        "issuer": base(profile),
        "authorization_endpoint": authorization_endpoint_url(&profile.base_url),
        "token_endpoint": token_endpoint_url(&profile.base_url),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code"],
        "code_challenge_methods_supported": ["S256"],
        // Cliente IndieAuth é público por desenho (client_id é uma
        // URL, sem segredo); o default do RFC seria client_secret_basic.
        "token_endpoint_auth_methods_supported": ["none"],
        "scopes_supported": SUPPORTED_SCOPES,
    })
}

/// `GET /.well-known/oauth-authorization-server`: sem perfil
/// configurado, o mesmo 503 das demais rotas (não há issuer).
pub(crate) async fn oauth_authorization_server_metadata(
    State(state): State<Arc<AppState>>,
) -> Response {
    let Some(profile) = operator_profile(&state.store) else {
        return unavailable();
    };
    Json(authorization_server_metadata(&profile)).into_response()
}
