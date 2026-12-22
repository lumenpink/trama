//! Descoberta e metadata IndieAuth (ticket #28, SPEC-012), o
//! endpoint de autorização (ticket #29, SPEC-013) e o token
//! endpoint com verificação (ticket #30, SPEC-014).
//!
//! A fatia do #28 só anuncia e descreve; a do #29 serve o
//! authorization endpoint: login reaproveitado do cliente web (#11),
//! tela de consentimento, PKCE S256 obrigatório, validação do
//! `redirect_uri` contra o que o cliente declara na própria página
//! (buscada com o fetch guardado anti-SSRF) e código de autorização
//! de uso único emitido pela `trama-identity`. A do #30 serve o
//! token endpoint: `POST` troca o código (via a primitiva de
//! resgate do #29) por access token no mesmo cofre dos tokens de
//! API — ou só pelo `me`, no fluxo de identidade — e `GET` verifica
//! um Bearer para servidores de recurso. As URLs anunciadas vêm das
//! constantes do adapter IndieWeb — a mesma fonte das tags `<link>`
//! do HTML — então header, HTML e metadata nunca divergem.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::extract::{Extension, Query};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json, Redirect, Response};
use serde::Deserialize;
use trama_adapter_indieweb::{
    authorization_endpoint_url, client_display_name, discover_redirect_uris, parse_client_metadata,
    same_origin, token_endpoint_url, urls_equivalent, validate_client_id, OperatorProfile,
    AUTHORIZATION_ENDPOINT_PATH,
};
use url::Url;

use crate::admin::{check_csrf, csrf_input, esc, page};
use crate::{operator_profile, unavailable, AdminState, AppState};

/// Vocabulário de escopos dos tokens do Trama: formato `recurso:ação`
/// da `trama-identity`, lista canônica do ADR-005. Os literais moram
/// nas constantes da régua de API (#31, `api_auth`) — fonte única
/// para metadata, consentimento, emissão e conferência.
pub(crate) const SUPPORTED_SCOPES: [&str; 3] = [
    crate::api_auth::SCOPE_POST_WRITE,
    crate::api_auth::SCOPE_MEDIA_UPLOAD,
    crate::api_auth::SCOPE_REACTIONS_READ,
];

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
    Extension(state): Extension<Arc<AppState>>,
) -> Response {
    let Some(profile) = operator_profile(&state.store) else {
        return unavailable();
    };
    Json(authorization_server_metadata(&profile)).into_response()
}

// ---- Endpoint de autorização (ticket #29, SPEC-013) -----------------------

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

/// Percent-encoding estrito (RFC 3986): só os não-reservados passam.
/// É com ele que o pedido de autorização é remontado no `next` do
/// login — ida e volta sem ambiguidade.
fn percent_encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// Parâmetros do pedido de autorização, como chegam (query do GET;
/// o POST da decisão remonta a mesma forma dos campos do form).
#[derive(Debug, Default, Deserialize)]
pub(crate) struct AuthorizeQuery {
    #[serde(default)]
    response_type: Option<String>,
    #[serde(default)]
    client_id: Option<String>,
    #[serde(default)]
    redirect_uri: Option<String>,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    code_challenge: Option<String>,
    #[serde(default)]
    code_challenge_method: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    me: Option<String>,
}

/// Pedido validado e normalizado: URLs parseadas, escopos pedidos
/// deduplicados, PKCE conferido. Erro aqui é página 400 do Trama —
/// nunca redirect, porque o redirect ainda não foi validado.
struct AuthorizeRequest {
    /// `response_type` como veio (`code` ou o apelido legado `id`),
    /// para remontar o pedido e o form sem reescrever a história.
    response_type: String,
    client_id: Url,
    redirect_uri: Url,
    state: Option<String>,
    requested_scopes: Vec<String>,
    code_challenge: String,
}

impl AuthorizeRequest {
    /// Sem escopo pedido (ou fluxo `id`), o código só prova
    /// identidade: o token endpoint não emite access token para ele.
    fn identity_only(&self) -> bool {
        self.requested_scopes.is_empty()
    }
}

fn validate_request(query: &AuthorizeQuery) -> Result<AuthorizeRequest, String> {
    let response_type = query.response_type.as_deref().unwrap_or("code");
    let identity_alias = match response_type {
        "code" => false,
        "id" => true,
        other => return Err(format!("response_type não suportado: {other}")),
    };
    let client_raw = query
        .client_id
        .as_deref()
        .filter(|value| !value.trim().is_empty())
        .ok_or("client_id é obrigatório")?;
    let client_id =
        Url::parse(client_raw).map_err(|_| "client_id não é uma URL absoluta".to_string())?;
    validate_client_id(&client_id)?;
    let redirect_raw = query
        .redirect_uri
        .as_deref()
        .filter(|value| !value.trim().is_empty())
        .ok_or("redirect_uri é obrigatório")?;
    let redirect_uri =
        Url::parse(redirect_raw).map_err(|_| "redirect_uri não é uma URL absoluta".to_string())?;
    if redirect_uri.fragment().is_some() {
        return Err("redirect_uri não pode ter fragmento".to_string());
    }
    // PKCE obrigatório, e só S256: método ausente no RFC 7636 é
    // `plain`, e `plain` aqui é recusa (a metadata já declarava).
    let code_challenge = query
        .code_challenge
        .as_deref()
        .filter(|value| !value.trim().is_empty())
        .ok_or("code_challenge é obrigatório (PKCE)")?
        .to_string();
    match query.code_challenge_method.as_deref() {
        Some("S256") => {}
        _ => return Err("code_challenge_method precisa ser S256".to_string()),
    }
    let mut requested_scopes: Vec<String> = Vec::new();
    if !identity_alias {
        if let Some(scope) = &query.scope {
            for item in scope.split_whitespace() {
                if !requested_scopes.iter().any(|seen| seen == item) {
                    requested_scopes.push(item.to_string());
                }
            }
        }
    }
    Ok(AuthorizeRequest {
        response_type: response_type.to_string(),
        client_id,
        redirect_uri,
        state: query.state.clone().filter(|value| !value.is_empty()),
        requested_scopes,
        code_challenge,
    })
}

/// O pedido remontado como caminho + query, na ordem canônica dos
/// parâmetros: é o `next` do login e o destino da volta.
fn authorize_url(request: &AuthorizeRequest) -> String {
    let mut fields: Vec<(&str, String)> = vec![
        ("response_type", request.response_type.clone()),
        ("client_id", request.client_id.to_string()),
        ("redirect_uri", request.redirect_uri.to_string()),
    ];
    if let Some(state) = &request.state {
        fields.push(("state", state.clone()));
    }
    if !request.requested_scopes.is_empty() {
        fields.push(("scope", request.requested_scopes.join(" ")));
    }
    fields.push(("code_challenge", request.code_challenge.clone()));
    fields.push(("code_challenge_method", "S256".to_string()));
    let query = fields
        .iter()
        .map(|(key, value)| format!("{key}={}", percent_encode(value)))
        .collect::<Vec<_>>()
        .join("&");
    format!("{AUTHORIZATION_ENDPOINT_PATH}?{query}")
}

/// Sessão válida do cliente web, sem o redirect do `require_auth`:
/// quem decide o destino da operadora sem sessão é o authorize
/// (login com `next` para este pedido).
fn session(state: &AppState, headers: &HeaderMap) -> Option<(AdminState, String)> {
    let admin = state.admin.clone()?;
    let token = crate::admin::cookie_value(headers, "trama_session")?;
    admin
        .session
        .verify(&token, now_unix())
        .map(|_| (admin, token))
}

fn error_page(status: StatusCode, message: &str) -> Response {
    (
        status,
        page(
            "Autorização recusada",
            &format!(
                "<h1>Autorização recusada</h1><p class=\"erro\">{}</p>\
                 <p><a href=\"/\">Voltar ao site</a></p>",
                esc(message)
            ),
        ),
    )
        .into_response()
}

/// O que a página do cliente conta sobre ele: nome para exibir e os
/// redirects que ele declara para si.
struct ClientInfo {
    name: Option<String>,
    declared: Vec<Url>,
}

/// Busca a página do `client_id` com o fetch guardado do servidor
/// (o mesmo anti-SSRF do webmention; cliente novo, nenhum). Falha de
/// busca não é erro do pedido: a lista de declarados nasce vazia e
/// só o caso base (mesma autoridade) passa na validação.
async fn fetch_client_info(state: &AppState, client_id: &Url) -> ClientInfo {
    let empty = ClientInfo {
        name: None,
        declared: Vec::new(),
    };
    let Ok(response) = state.fetcher.get(client_id).await else {
        return empty;
    };
    if !(200..300).contains(&response.status) {
        return empty;
    }
    let link_headers = response.header_values("link");
    let body = response.body_text();
    if response.content_type().as_deref() == Some("application/json") {
        // Documento de metadata do cliente: só vale se o `client_id`
        // dentro dele for a URL buscada (spec §4.2.1).
        if let Some(metadata) = parse_client_metadata(&body) {
            let declared_by_doc = metadata.client_id.as_deref().is_some_and(|declared| {
                Url::parse(declared).is_ok_and(|url| urls_equivalent(&url, client_id))
            });
            if declared_by_doc {
                let mut declared = discover_redirect_uris(&link_headers, None, &response.final_url);
                for raw in &metadata.redirect_uris {
                    if let Ok(url) = response.final_url.join(raw) {
                        if !declared.contains(&url) {
                            declared.push(url);
                        }
                    }
                }
                return ClientInfo {
                    name: metadata.client_name,
                    declared,
                };
            }
        }
        return empty;
    }
    ClientInfo {
        name: client_display_name(&body),
        declared: discover_redirect_uris(&link_headers, Some(&body), &response.final_url),
    }
}

/// A regra da spec §4.2.2/§5.2: mesma autoridade do `client_id`
/// passa sem declaração; autoridade diferente exige correspondência
/// exata com um redirect declarado pelo cliente.
fn redirect_allowed(request: &AuthorizeRequest, info: &ClientInfo) -> bool {
    same_origin(&request.client_id, &request.redirect_uri)
        || info
            .declared
            .iter()
            .any(|declared| urls_equivalent(declared, &request.redirect_uri))
}

fn scope_description(scope: &str) -> &'static str {
    match scope {
        "post:write" => "publicar e editar posts",
        "media:upload" => "enviar mídia",
        "reactions:read" => "ler as reações recebidas",
        "reactions:write" => "enviar reações de silos (backfeed)",
        _ => "",
    }
}

fn hidden(name: &str, value: &str) -> String {
    format!(
        "<input type=\"hidden\" name=\"{name}\" value=\"{}\">",
        esc(value)
    )
}

/// Tela de consentimento: quem pede, para onde volta, o que está
/// sendo pedido — escopo suportado vira checkbox marcado; o resto é
/// texto, nunca opção concedível.
fn consent_page(
    admin: &AdminState,
    token: &str,
    request: &AuthorizeRequest,
    info: &ClientInfo,
) -> Response {
    let client_label = match &info.name {
        Some(name) => format!(
            "<strong>{}</strong> (<a href=\"{}\">{}</a>)",
            esc(name),
            esc(request.client_id.as_ref()),
            esc(request.client_id.as_ref())
        ),
        None => format!(
            "<a href=\"{}\">{}</a>",
            esc(request.client_id.as_ref()),
            esc(request.client_id.as_ref())
        ),
    };
    let mut scope_block = String::new();
    if request.identity_only() {
        scope_block.push_str(
            "<p>Este aplicativo quer apenas <strong>confirmar a sua identidade</strong>: \
             nenhum acesso ao seu Trama será concedido, só a confirmação de que \
             você é a dona deste endereço.</p>",
        );
    } else {
        let mut items = String::new();
        let mut unsupported = Vec::new();
        for scope in &request.requested_scopes {
            if SUPPORTED_SCOPES.contains(&scope.as_str()) {
                items.push_str(&format!(
                    "<label><input type=\"checkbox\" name=\"scope\" value=\"{}\" checked \
                     style=\"width:auto\"> {} — {}</label>",
                    esc(scope),
                    esc(scope),
                    scope_description(scope),
                ));
            } else {
                unsupported.push(scope.as_str());
            }
        }
        scope_block.push_str(&format!(
            "<p>Este aplicativo pede acesso ao seu Trama. Marque o que ele pode fazer:</p>{items}"
        ));
        if !unsupported.is_empty() {
            scope_block.push_str(&format!(
                "<p>Escopos pedidos que esta instância não suporta (não serão concedidos): {}</p>",
                esc(&unsupported.join(", "))
            ));
        }
    }
    let state_input = request
        .state
        .as_deref()
        .map(|state| hidden("state", state))
        .unwrap_or_default();
    let body = format!(
        "<h1>Autorizar aplicativo</h1>\
         <p>{client_label} quer se conectar ao seu Trama.</p>\
         <form method=\"post\" action=\"{AUTHORIZATION_ENDPOINT_PATH}\">{csrf}\
         {scope_block}\
         <p>Depois da sua decisão, você volta para <code>{}</code>.</p>\
         {client_input}{redirect_input}{state_input}{type_input}{challenge_input}\
         <input type=\"hidden\" name=\"code_challenge_method\" value=\"S256\">\
         <input type=\"hidden\" name=\"requested_scope\" value=\"{requested}\">\
         <button type=\"submit\" name=\"decision\" value=\"approve\">Autorizar</button>\
         <button type=\"submit\" name=\"decision\" value=\"deny\">Cancelar</button></form>",
        esc(request.redirect_uri.as_ref()),
        csrf = csrf_input(admin, token),
        client_input = hidden("client_id", request.client_id.as_ref()),
        redirect_input = hidden("redirect_uri", request.redirect_uri.as_ref()),
        type_input = hidden("response_type", &request.response_type),
        challenge_input = hidden("code_challenge", &request.code_challenge),
        requested = esc(&request.requested_scopes.join(" ")),
    );
    page("Autorizar aplicativo", &body).into_response()
}

/// Redirect 302 para o cliente, com os parâmetros na query do
/// `redirect_uri` já validado (spec §5.2.1 / RFC 9207).
fn redirect_back(request: &AuthorizeRequest, params: &[(&str, &str)]) -> Response {
    let mut url = request.redirect_uri.clone();
    {
        let mut query = url.query_pairs_mut();
        for (key, value) in params {
            query.append_pair(key, value);
        }
    }
    (StatusCode::FOUND, [(header::LOCATION, url.to_string())]).into_response()
}

/// `GET /auth/authorize`: valida o pedido, garante a sessão (login
/// com volta) e mostra o consentimento.
pub(crate) async fn authorize_page(
    Extension(state): Extension<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<AuthorizeQuery>,
) -> Response {
    let Some(_profile) = operator_profile(&state.store) else {
        return unavailable();
    };
    if state.admin.is_none() {
        return unavailable();
    }
    let request = match validate_request(&query) {
        Ok(request) => request,
        Err(message) => return error_page(StatusCode::BAD_REQUEST, &message),
    };
    let Some((admin, token)) = session(&state, &headers) else {
        let next = percent_encode(&authorize_url(&request));
        return Redirect::to(&format!("/admin/login?next={next}")).into_response();
    };
    let info = fetch_client_info(&state, &request.client_id).await;
    if !redirect_allowed(&request, &info) {
        return error_page(
            StatusCode::BAD_REQUEST,
            "o redirect_uri não é da mesma origem do cliente nem foi declarado por ele",
        );
    }
    consent_page(&admin, &token, &request, &info)
}

/// Form da decisão: os parâmetros do pedido voltam em campos
/// ocultos — dado de terceiro, revalidado inteiro no servidor.
/// O parse é manual (não o `Form` do axum) porque o
/// `serde_urlencoded` não coleta chave repetida em lista, e os
/// escopos marcados são justamente chaves `scope` repetidas.
struct AuthorizeForm {
    csrf: String,
    decision: String,
    client_id: Option<String>,
    redirect_uri: Option<String>,
    state: Option<String>,
    response_type: Option<String>,
    code_challenge: Option<String>,
    code_challenge_method: Option<String>,
    requested_scope: Option<String>,
    scope: Vec<String>,
}

/// Decodifica um componente urlencoded (`+` é espaço, `%XX` é byte).
fn form_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let pair = &value[i + 1..i + 3];
                match u8::from_str_radix(pair, 16) {
                    Ok(byte) => {
                        out.push(byte);
                        i += 3;
                    }
                    Err(_) => {
                        out.push(bytes[i]);
                        i += 1;
                    }
                }
            }
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Corpo urlencoded como pares (chave, valor), na ordem enviada —
/// chave repetida aparece repetida, que é o ponto.
fn parse_form(body: &str) -> Vec<(String, String)> {
    body.split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            (form_decode(key), form_decode(value))
        })
        .collect()
}

fn form_one(pairs: &[(String, String)], name: &str) -> Option<String> {
    pairs
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.clone())
}

fn form_from_body(body: &str) -> AuthorizeForm {
    let pairs = parse_form(body);
    AuthorizeForm {
        csrf: form_one(&pairs, "csrf").unwrap_or_default(),
        decision: form_one(&pairs, "decision").unwrap_or_default(),
        client_id: form_one(&pairs, "client_id"),
        redirect_uri: form_one(&pairs, "redirect_uri"),
        state: form_one(&pairs, "state"),
        response_type: form_one(&pairs, "response_type"),
        code_challenge: form_one(&pairs, "code_challenge"),
        code_challenge_method: form_one(&pairs, "code_challenge_method"),
        requested_scope: form_one(&pairs, "requested_scope"),
        scope: pairs
            .iter()
            .filter(|(key, _)| key == "scope")
            .map(|(_, value)| value.clone())
            .collect(),
    }
}

/// A verificação de código do fluxo de autenticação (SPEC-024,
/// #60): o cliente sem escopos (webmention.rocks, IndieLogin)
/// verifica o código com um POST ao próprio authorization endpoint,
/// sem sessão — a prova é o código. Sucesso é JSON só com `me`:
/// nenhum access token nasce aqui, mesmo com escopos no código;
/// token é assunto exclusivo do token endpoint.
fn authorize_verify(
    state: &AppState,
    profile: &OperatorProfile,
    pairs: &[(String, String)],
) -> Response {
    match redeem_from_pairs(state, pairs) {
        Ok(_grant) => (
            [(header::CACHE_CONTROL, "no-store")],
            Json(serde_json::json!({ "me": profile_url(profile) })),
        )
            .into_response(),
        Err(response) => response,
    }
}

/// `POST /auth/authorize`: a decisão da operadora. Revalida tudo
/// (cliente, redirect buscando a página do cliente de novo, PKCE),
/// confere o CSRF da sessão e só então nega com redirect ou emite o
/// código com os escopos consentidos.
///
/// O mesmo POST recebe a verificação de código da SPEC-024: corpo
/// com `code` e sem `decision` não é decisão de ninguém — é a perna
/// de autenticação, desviada antes de sessão e de cliente web.
pub(crate) async fn authorize_submit(
    Extension(state): Extension<Arc<AppState>>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let Some(profile) = operator_profile(&state.store) else {
        return unavailable();
    };
    let body_text = String::from_utf8_lossy(&body);
    let pairs = parse_form(&body_text);
    if form_one(&pairs, "decision").is_none() && form_one(&pairs, "code").is_some() {
        return authorize_verify(&state, &profile, &pairs);
    }
    if state.admin.is_none() {
        return unavailable();
    }
    let form = form_from_body(&body_text);
    let query = AuthorizeQuery {
        response_type: form.response_type.clone(),
        client_id: form.client_id.clone(),
        redirect_uri: form.redirect_uri.clone(),
        state: form.state.clone(),
        scope: form.requested_scope.clone(),
        code_challenge: form.code_challenge.clone(),
        code_challenge_method: form.code_challenge_method.clone(),
        me: None,
    };
    let request = match validate_request(&query) {
        Ok(request) => request,
        Err(message) => return error_page(StatusCode::BAD_REQUEST, &message),
    };
    let Some((admin, token)) = session(&state, &headers) else {
        let next = percent_encode(&authorize_url(&request));
        return Redirect::to(&format!("/admin/login?next={next}")).into_response();
    };
    if let Err(response) = check_csrf(&admin, &token, &form.csrf) {
        return response;
    }
    let info = fetch_client_info(&state, &request.client_id).await;
    if !redirect_allowed(&request, &info) {
        return error_page(
            StatusCode::BAD_REQUEST,
            "o redirect_uri não é da mesma origem do cliente nem foi declarado por ele",
        );
    }
    match form.decision.as_str() {
        "deny" => {
            let mut params = vec![("error", "access_denied")];
            if let Some(state_value) = &request.state {
                params.push(("state", state_value.as_str()));
            }
            redirect_back(&request, &params)
        }
        "approve" => {
            // Concedido = marcado ∩ pedido ∩ suportado: nem o
            // cliente nem um form adulterado ampliam o consentido.
            let granted: Vec<String> = form
                .scope
                .iter()
                .filter(|scope| {
                    request.requested_scopes.contains(scope)
                        && SUPPORTED_SCOPES.contains(&scope.as_str())
                })
                .cloned()
                .collect();
            let now = trama_storage_sqlite::now_rfc3339();
            match trama_identity::issue_auth_code(
                &state.store,
                request.client_id.as_ref(),
                request.redirect_uri.as_ref(),
                granted,
                &request.code_challenge,
                &now,
            ) {
                Ok(code) => {
                    let mut params = vec![("code", code.as_str())];
                    if let Some(state_value) = &request.state {
                        params.push(("state", state_value.as_str()));
                    }
                    params.push(("iss", base(&profile)));
                    redirect_back(&request, &params)
                }
                Err(error) => error_page(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    &format!("não foi possível emitir o código: {error}"),
                ),
            }
        }
        _ => error_page(
            StatusCode::BAD_REQUEST,
            "decisão desconhecida: use Autorizar ou Cancelar",
        ),
    }
}

// ---- Token endpoint (ticket #30, SPEC-014) --------------------------------

/// O `me` da operadora: a página canônica do perfil — a base da
/// instância com barra final (a home, onde mora o h-card).
fn profile_url(profile: &OperatorProfile) -> String {
    format!("{}/", base(profile))
}

/// Erro no formato do OAuth (RFC 6749 §5.2): HTTP 400, JSON só com
/// o campo `error`, `Cache-Control: no-store` — e nenhum detalhe
/// interno no corpo, nunca.
fn oauth_error(error: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        [(header::CACHE_CONTROL, "no-store")],
        Json(serde_json::json!({ "error": error })),
    )
        .into_response()
}

/// Falha nossa (banco, emissão) no token endpoint: 500 com o erro
/// genérico do RFC, igualmente sem detalhe.
fn oauth_server_error() -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        [(header::CACHE_CONTROL, "no-store")],
        Json(serde_json::json!({ "error": "server_error" })),
    )
        .into_response()
}

/// `POST /auth/token`: a troca do código de autorização por access
/// token. A conferência pesada é da primitiva do #29
/// (`redeem_auth_code`: consome na primeira tentativa, confere
/// expiração, vínculo e PKCE) — desencontro é `invalid_grant`, um
/// erro só, sem dizer qual perna falhou. Com escopos concedidos,
/// emite o access token no mesmo cofre dos tokens de API; sem
/// escopo (fluxo de identidade), responde só o `me` e nenhum token
/// nasce.
/// O resgate de código a partir do corpo urlencoded, compartilhado
/// pelo token endpoint (SPEC-014) e pela verificação no
/// authorization endpoint (SPEC-024): as duas pernas conferem o
/// mesmo — grant, campos obrigatórios e a primitiva
/// `redeem_auth_code`, com o mesmo formato de erro OAuth.
/// `grant_type` diferente de authorization_code é recusa nomeada;
/// ausente passa como authorization_code (clientes IndieAuth
/// antigos omitem o campo; código, vínculo e PKCE continuam
/// obrigatórios). Desencontro no resgate é `invalid_grant`, um erro
/// só, sem dizer qual perna falhou.
fn redeem_from_pairs(
    state: &AppState,
    pairs: &[(String, String)],
) -> Result<trama_identity::AuthCodeGrant, Response> {
    if let Some(grant_type) = form_one(pairs, "grant_type") {
        if grant_type != "authorization_code" {
            return Err(oauth_error("unsupported_grant_type"));
        }
    }
    let required = |name: &str| form_one(pairs, name).filter(|value| !value.trim().is_empty());
    let (Some(code), Some(client_id), Some(redirect_uri), Some(code_verifier)) = (
        required("code"),
        required("client_id"),
        required("redirect_uri"),
        required("code_verifier"),
    ) else {
        return Err(oauth_error("invalid_request"));
    };
    let now = trama_storage_sqlite::now_rfc3339();
    match trama_identity::redeem_auth_code(
        &state.store,
        &code,
        &client_id,
        &redirect_uri,
        &code_verifier,
        &now,
    ) {
        Ok(Some(grant)) => Ok(grant),
        Ok(None) => Err(oauth_error("invalid_grant")),
        Err(_) => Err(oauth_server_error()),
    }
}

pub(crate) async fn token_exchange(
    Extension(state): Extension<Arc<AppState>>,
    body: axum::body::Bytes,
) -> Response {
    let Some(profile) = operator_profile(&state.store) else {
        return unavailable();
    };
    let pairs = parse_form(&String::from_utf8_lossy(&body));
    let grant = match redeem_from_pairs(&state, &pairs) {
        Ok(grant) => grant,
        Err(response) => return response,
    };
    let me = profile_url(&profile);
    if grant.scopes.is_empty() {
        return (
            [(header::CACHE_CONTROL, "no-store")],
            Json(serde_json::json!({ "me": me })),
        )
            .into_response();
    }
    match trama_identity::create_indieauth_token(
        &state.store,
        &grant.client_id,
        grant.scopes.clone(),
        &trama_storage_sqlite::now_rfc3339(),
    ) {
        Ok(created) => (
            [(header::CACHE_CONTROL, "no-store")],
            Json(serde_json::json!({
                "me": me,
                "access_token": created.token,
                "token_type": "Bearer",
                "scope": grant.scopes.join(" "),
            })),
        )
            .into_response(),
        Err(_) => oauth_server_error(),
    }
}

/// `GET /auth/token`: verificação de Bearer para servidores de
/// recurso, o padrão da IndieAuth. Token válido devolve `me`,
/// `client_id` (a URL do cliente; `null` para token de API) e
/// `scope`. Ausente, malformado, desconhecido ou revogado: 401, um
/// caso só. A autenticação é a da régua compartilhada das rotas de
/// API (#31, `api_auth`) e carimba o uso — os dois tipos de token
/// passam pela mesma régua. Verificação não exige escopo: ela é a
/// ferramenta de quem confere, não uma operação.
pub(crate) async fn token_verify(
    Extension(state): Extension<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    let Some(profile) = operator_profile(&state.store) else {
        return unavailable();
    };
    match crate::api_auth::authenticate_bearer(&state, &headers) {
        Ok(info) => Json(serde_json::json!({
            "me": profile_url(&profile),
            "client_id": info.client_id,
            "scope": info.scopes.join(" "),
        }))
        .into_response(),
        Err(response) => response,
    }
}
