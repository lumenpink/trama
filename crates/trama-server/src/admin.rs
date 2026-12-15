//! Cliente web base da operadora (ticket #11, SPEC-009): login com a
//! senha Argon2id, sessão HMAC em cookie, compositor dos 7 tipos, caixa
//! unificada de reações com reply routing exclusivo e saúde da fila.
//!
//! HTML simples renderizado no servidor, formulários server-side, sem
//! JavaScript. Sem segredo de sessão configurado ou sem senha definida o
//! painel é 503 — falha fechada, nunca login aberto. Sem sessão, só as
//! páginas públicas do restante do servidor existem.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::extract::{Form, Multipart, Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Redirect, Response};
use rand::rngs::OsRng;
use rand::RngCore;
use serde::Deserialize;
use trama_adapter_activitypub::{delete_activity, entry_activity, update_activity};
use trama_adapter_indieweb::{entry_collection, JoajuRenderer, AUTHORIZATION_ENDPOINT_PATH};
use trama_core::{
    EntryType, EntryValidator, InteractionContext, MediaAttachment, MediaKind, Protocol,
    UniversalEntry, Visibility,
};
use trama_identity::{verify_password, SessionSigner};
use trama_storage_sqlite::SqliteStore;

use crate::{ap_profile_of, enqueue_entry_delivery, enqueue_outbound, AppState};

/// Sessão dura 24h; o prazo vai carimbado no próprio token HMAC.
const SESSION_TTL_SECS: i64 = 24 * 3600;
/// Rate limit de login: 5 falhas em 10 minutos por instância.
const LOGIN_MAX_FAILURES: usize = 5;
const LOGIN_WINDOW_SECS: i64 = 600;

/// Estado do cliente: assinador de sessão + janela de falhas de login
/// em memória (single-tenant não pede tabela nova).
#[derive(Clone)]
pub struct AdminState {
    pub session: SessionSigner,
    failures: Arc<Mutex<Vec<i64>>>,
}

impl AdminState {
    pub fn new(session: SessionSigner) -> Self {
        Self {
            session,
            failures: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn login_blocked(&self, now: i64) -> bool {
        let mut failures = self.failures.lock().expect("lock de rate limit");
        failures.retain(|at| now - at < LOGIN_WINDOW_SECS);
        failures.len() >= LOGIN_MAX_FAILURES
    }

    fn record_failure(&self, now: i64) {
        let mut failures = self.failures.lock().expect("lock de rate limit");
        failures.retain(|at| now - at < LOGIN_WINDOW_SECS);
        failures.push(now);
    }

    fn clear_failures(&self) {
        self.failures.lock().expect("lock de rate limit").clear();
    }
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

fn now() -> String {
    trama_storage_sqlite::now_rfc3339()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn random_hex(prefix: &str) -> String {
    let mut bytes = [0u8; 16];
    OsRng.fill_bytes(&mut bytes);
    format!("{prefix}-{}", hex(&bytes))
}

/// Percent-encode para montar a URL de retorno do upload de mídia.
fn urlencode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' | b':' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// Escape mínimo para texto da operadora e de terceiros em HTML.
pub(crate) fn esc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Moldura de página do painel: legível, sem animação, foco visível
/// pelo padrão do navegador, fonte do sistema.
pub(crate) fn page(title: &str, inner: &str) -> Html<String> {
    Html(format!(
        "<!DOCTYPE html>\n<html lang=\"pt-BR\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <title>{title} — Trama</title>\n<style>\n\
         body {{ font-family: system-ui, sans-serif; max-width: 44rem; margin: 2rem auto; \
         padding: 0 1rem; line-height: 1.5; }}\n\
         label {{ display: block; margin-top: 1rem; font-weight: 600; }}\n\
         input, select, textarea {{ width: 100%; padding: 0.4rem; margin-top: 0.25rem; }}\n\
         button {{ margin-top: 1rem; padding: 0.5rem 1rem; }}\n\
         nav a {{ margin-right: 1rem; }}\n\
         .erro {{ border: 1px solid #b00; padding: 0.5rem 1rem; }}\n\
         .ok {{ border: 1px solid #080; padding: 0.5rem 1rem; }}\n\
         table {{ border-collapse: collapse; width: 100%; }}\n\
         td, th {{ border-bottom: 1px solid #999; padding: 0.3rem; text-align: left; \
         vertical-align: top; }}\n</style>\n</head>\n<body>\n{inner}\n</body>\n</html>",
        title = esc(title)
    ))
}

pub(crate) fn nav() -> &'static str {
    "<nav><a href=\"/admin\">Painel</a><a href=\"/admin/compose\">Compor</a>\
     <a href=\"/admin/inbox\">Caixa de reações</a><a href=\"/admin/moderation\">Moderação</a>\
     <a href=\"/admin/health\">Saúde da federação</a>\
     <a href=\"/\">Site público</a></nav>"
}

fn unavailable() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        page(
            "Cliente desligado",
            "<h1>Cliente web desligado</h1><p>Configure o diretório de segredos \
             (TRAMA_SECRETS_DIR) e a senha da operadora no setup de identidade.</p>",
        ),
    )
        .into_response()
}

pub(crate) fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    let raw = headers.get(header::COOKIE)?.to_str().ok()?;
    for part in raw.split(';') {
        let part = part.trim();
        if let Some(value) = part.strip_prefix(&format!("{name}=")) {
            return Some(value.to_string());
        }
    }
    None
}

/// Sessão válida devolve (estado admin, token). Sem admin configurado é
/// 503; sem sessão válida, redirect para o login.
pub(crate) fn require_auth(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<(AdminState, String), Response> {
    let Some(admin) = &state.admin else {
        return Err(unavailable());
    };
    let Some(token) = cookie_value(headers, "trama_session") else {
        return Err(Redirect::to("/admin/login").into_response());
    };
    if admin.session.verify(&token, now_unix()).is_none() {
        return Err(Redirect::to("/admin/login").into_response());
    }
    Ok((admin.clone(), token))
}

pub(crate) fn check_csrf(admin: &AdminState, token: &str, form_csrf: &str) -> Result<(), Response> {
    if admin.session.verify_csrf(token, form_csrf) {
        Ok(())
    } else {
        Err((
            StatusCode::FORBIDDEN,
            page(
                "CSRF",
                "<h1>Token CSRF inválido</h1><p>Volte e envie o formulário de novo.</p>",
            ),
        )
            .into_response())
    }
}

pub(crate) fn csrf_input(admin: &AdminState, token: &str) -> String {
    format!(
        "<input type=\"hidden\" name=\"csrf\" value=\"{}\">",
        admin.session.csrf_token(token)
    )
}

fn secure_cookie(state: &AppState) -> &'static str {
    match state.store.actor_profile() {
        Ok(Some(profile)) if profile.base_url.starts_with("https://") => "; Secure",
        _ => "",
    }
}

// ---- Login / logout -------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
pub struct LoginQuery {
    #[serde(default)]
    next: Option<String>,
}

/// Para onde o login pode devolver a operadora: só o pedido de
/// autorização IndieAuth (#29, SPEC-013), como caminho local desta
/// instância. É glue de um fluxo só — `next` genérico viraria
/// redirect aberto esperando um form adulterado.
fn valid_login_next(next: Option<&str>) -> Option<&str> {
    let next = next?;
    (next == AUTHORIZATION_ENDPOINT_PATH
        || next.starts_with(&format!("{AUTHORIZATION_ENDPOINT_PATH}?")))
    .then_some(next)
}

pub async fn login_page(
    State(state): State<Arc<AppState>>,
    Query(query): Query<LoginQuery>,
) -> Response {
    let Some(_admin) = &state.admin else {
        return unavailable();
    };
    login_form(&state, None, valid_login_next(query.next.as_deref()))
}

fn login_form(state: &AppState, error: Option<&str>, next: Option<&str>) -> Response {
    let mut bytes = [0u8; 16];
    OsRng.fill_bytes(&mut bytes);
    let csrf = hex(&bytes);
    let error_html = error
        .map(|message| format!("<p class=\"erro\">{}</p>", esc(message)))
        .unwrap_or_default();
    let next_input = next
        .map(|next| {
            format!(
                "<input type=\"hidden\" name=\"next\" value=\"{}\">",
                esc(next)
            )
        })
        .unwrap_or_default();
    let body = format!(
        "<h1>Entrar no Trama</h1>{error_html}\
         <form method=\"post\" action=\"/admin/login\">\
         <input type=\"hidden\" name=\"csrf\" value=\"{csrf}\">{next_input}\
         <label for=\"password\">Senha da operadora</label>\
         <input id=\"password\" name=\"password\" type=\"password\" autocomplete=\"current-password\" required>\
         <button type=\"submit\">Entrar</button></form>"
    );
    (
        [(
            header::SET_COOKIE,
            format!(
                "trama_csrf={csrf}; HttpOnly; SameSite=Lax; Path=/{}",
                secure_cookie(state)
            ),
        )],
        page("Entrar", &body),
    )
        .into_response()
}

#[derive(Debug, Deserialize)]
pub struct LoginForm {
    password: String,
    csrf: String,
    /// Volta do fluxo IndieAuth (#29): validado de novo na submissão,
    /// nunca confiado do form.
    #[serde(default)]
    next: Option<String>,
}

pub async fn login_submit(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<LoginForm>,
) -> Response {
    let Some(admin) = &state.admin else {
        return unavailable();
    };
    // Double-submit: o token do formulário precisa ser o do cookie.
    if cookie_value(&headers, "trama_csrf").as_deref() != Some(form.csrf.as_str())
        || form.csrf.is_empty()
    {
        return (
            StatusCode::FORBIDDEN,
            page("CSRF", "<h1>Token CSRF inválido</h1>"),
        )
            .into_response();
    }
    let now = now_unix();
    if admin.login_blocked(now) {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            page(
                "Muitas tentativas",
                "<h1>Muitas tentativas de login</h1><p>Espere alguns minutos e tente de novo.</p>",
            ),
        )
            .into_response();
    }
    match verify_password(&state.store, &form.password) {
        Ok(true) => {
            admin.clear_failures();
            let token = admin.session.issue("operator", now + SESSION_TTL_SECS);
            let target = valid_login_next(form.next.as_deref()).unwrap_or("/admin");
            (
                [(
                    header::SET_COOKIE,
                    format!(
                        "trama_session={token}; HttpOnly; SameSite=Lax; Path=/; Max-Age={SESSION_TTL_SECS}{}",
                        secure_cookie(&state)
                    ),
                )],
                Redirect::to(target),
            )
                .into_response()
        }
        _ => {
            admin.record_failure(now);
            let mut response = login_form(
                &state,
                Some("Senha não confere."),
                valid_login_next(form.next.as_deref()),
            );
            *response.status_mut() = StatusCode::UNAUTHORIZED;
            response
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct CsrfForm {
    csrf: String,
}

pub async fn logout(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<CsrfForm>,
) -> Response {
    let Ok((admin, token)) = require_auth(&state, &headers) else {
        return Redirect::to("/admin/login").into_response();
    };
    if let Err(response) = check_csrf(&admin, &token, &form.csrf) {
        return response;
    }
    (
        [(
            header::SET_COOKIE,
            "trama_session=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0".to_string(),
        )],
        Redirect::to("/"),
    )
        .into_response()
}

// ---- Painel e compositor --------------------------------------------------

fn is_draft(entry: &UniversalEntry) -> bool {
    entry
        .extensions
        .get("draft")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

fn is_live(entry: &UniversalEntry) -> bool {
    matches!(
        entry.visibility,
        Visibility::Public
            | Visibility::Unlisted
            | Visibility::FederatedOnly
            | Visibility::Followers
    )
}

pub async fn dashboard(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let (admin, token) = match require_auth(&state, &headers) {
        Ok(pair) => pair,
        Err(response) => return response,
    };
    let entries = state.store.recent_entries(50).unwrap_or_default();
    let mut rows = String::new();
    for entry in &entries {
        let draft = if is_draft(entry) { " · rascunho" } else { "" };
        rows.push_str(&format!(
            "<tr><td>{}</td><td>{}{}</td><td>{}</td>\
             <td><a href=\"/admin/entries/{}/edit\">editar</a></td>\
             <td><a href=\"/admin/inbox/{}\">reações</a></td></tr>",
            esc(entry.entry_type.as_str()),
            esc(entry.visibility.as_str()),
            draft,
            esc(entry.title.as_deref().unwrap_or(&entry.slug)),
            esc(&entry.slug),
            esc(&entry.id),
        ));
    }
    let body = format!(
        "{nav}<h1>Painel</h1>\
         <form method=\"post\" action=\"/admin/logout\">{csrf}\
         <button type=\"submit\">Sair</button></form>\
         <h2>Entradas recentes</h2>\
         <table><tr><th>Tipo</th><th>Visibilidade</th><th>Título</th><th></th><th></th></tr>\
         {rows}</table>",
        nav = nav(),
        csrf = csrf_input(&admin, &token),
    );
    page("Painel", &body).into_response()
}

#[derive(Debug, Default, Deserialize)]
pub struct EntryForm {
    #[serde(default)]
    csrf: String,
    #[serde(default)]
    entry_type: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    tags: String,
    #[serde(default)]
    target: String,
    #[serde(default)]
    photo_url: String,
    #[serde(default)]
    photo_alt: String,
    #[serde(default)]
    visibility: String,
    #[serde(default)]
    draft: Option<String>,
}

fn entry_type_options(selected: &str) -> String {
    let types = [
        "note", "article", "photo", "reply", "like", "repost", "bookmark",
    ];
    types
        .iter()
        .map(|kind| {
            let mark = if *kind == selected { " selected" } else { "" };
            format!("<option value=\"{kind}\"{mark}>{kind}</option>")
        })
        .collect()
}

fn visibility_options(selected: &str) -> String {
    [
        "public",
        "unlisted",
        "followers",
        "federated_only",
        "private",
    ]
    .iter()
    .map(|kind| {
        let mark = if *kind == selected { " selected" } else { "" };
        format!("<option value=\"{kind}\"{mark}>{kind}</option>")
    })
    .collect()
}

/// O que cada visibilidade significa, em texto simples, na tela de
/// edição (SPEC-011): a operadora escolhe sabendo a consequência,
/// não decorando o nome.
const VISIBILITY_GUIDE: &str = "<ul>\
<li><strong>public</strong>: aparece no site, nos feeds e federa para todas.</li>\
<li><strong>unlisted</strong>: tem página e link direto, federa, mas fica fora do stream e dos feeds.</li>\
<li><strong>followers</strong>: não aparece no site; federa só para as suas seguidoras.</li>\
<li><strong>federated_only</strong>: não aparece no site; federa para as redes, sem página pública.</li>\
<li><strong>private</strong>: só sua — não aparece no site e não federa. Rascunho é isto.</li>\
</ul>";

fn entry_form(
    admin: &AdminState,
    token: &str,
    action: &str,
    values: &EntryForm,
    error: Option<&str>,
    editing: Option<&UniversalEntry>,
) -> Response {
    let error_html = error
        .map(|message| format!("<p class=\"erro\">{}</p>", esc(message)))
        .unwrap_or_default();
    let draft_checked = if values.draft.is_some() {
        " checked"
    } else {
        ""
    };
    let delete_block = editing
        .map(|entry| {
            format!(
                "<h2>Excluir</h2><p>Excluir gera tombstone local e Delete no \
                 ActivityPub. Para confirmar, digite o slug <code>{}</code>:</p>\
                 <form method=\"post\" action=\"/admin/entries/{}/delete\">{}\
                 <label for=\"confirm\">Slug da entrada</label>\
                 <input id=\"confirm\" name=\"confirm\" required>\
                 <button type=\"submit\">Excluir entrada</button></form>",
                esc(&entry.slug),
                esc(&entry.slug),
                csrf_input(admin, token),
            )
        })
        .unwrap_or_default();
    // Upload de mídia local (#12, SPEC-010): formulário multipart
    // próprio — o compositor continua urlencoded (decisão da SPEC-010).
    // O nome do arquivo enviado é ignorado pela trama-media; tipo e
    // nome gravados nascem do conteúdo.
    let upload_block = format!(
        "<h2>Enviar mídia local</h2>\
         <p>JPEG, PNG, WebP ou GIF (imagem é re-encodada sem EXIF, com \
         miniatura), ou áudio/vídeo validado sem transcodificar. SVG não \
         é aceito. Depois de enviar, a URL local volta preenchida acima.</p>\
         <form method=\"post\" action=\"/admin/media/upload\" enctype=\"multipart/form-data\">{csrf}\
         <label for=\"media_file\">Arquivo</label>\
         <input id=\"media_file\" name=\"file\" type=\"file\" required>\
         <label for=\"media_alt\">Texto alternativo (foto)</label>\
         <input id=\"media_alt\" name=\"alt\">\
         <button type=\"submit\">Enviar mídia</button></form>",
        csrf = csrf_input(admin, token),
    );
    let body = format!(
        "{nav}<h1>{heading}</h1>{error_html}\
         <form method=\"post\" action=\"{action}\">{csrf}\
         <label for=\"entry_type\">Tipo</label>\
         <select id=\"entry_type\" name=\"entry_type\">{type_options}</select>\
         <label for=\"title\">Título (artigo e foto)</label>\
         <input id=\"title\" name=\"title\" value=\"{title}\">\
         <label for=\"summary\">Resumo</label>\
         <input id=\"summary\" name=\"summary\" value=\"{summary}\">\
         <label for=\"body\">Corpo em Markdown</label>\
         <textarea id=\"body\" name=\"body\" rows=\"10\">{body}</textarea>\
         <label for=\"tags\">Tags (separadas por vírgula)</label>\
         <input id=\"tags\" name=\"tags\" value=\"{tags}\">\
         <label for=\"target\">Alvo da interação (URL: resposta, curtida, repost ou bookmark)</label>\
         <input id=\"target\" name=\"target\" value=\"{target}\">\
         <label for=\"photo_url\">URL da foto (tipo photo)</label>\
         <input id=\"photo_url\" name=\"photo_url\" value=\"{photo_url}\">\
         <label for=\"photo_alt\">Texto alternativo da foto</label>\
         <input id=\"photo_alt\" name=\"photo_alt\" value=\"{photo_alt}\">\
         <label for=\"visibility\">Visibilidade</label>\
         <select id=\"visibility\" name=\"visibility\">{visibility_options}</select>\
         {visibility_guide}\
         <label><input type=\"checkbox\" name=\"draft\" value=\"1\"{draft_checked} style=\"width:auto\"> \
         Salvar como rascunho</label>\
         <button type=\"submit\">Salvar</button></form>{upload_block}{delete_block}",
        nav = nav(),
        heading = if editing.is_some() { "Editar entrada" } else { "Compor" },
        csrf = csrf_input(admin, token),
        type_options = entry_type_options(&values.entry_type),
        title = esc(&values.title),
        summary = esc(&values.summary),
        body = esc(&values.body),
        tags = esc(&values.tags),
        target = esc(&values.target),
        photo_url = esc(&values.photo_url),
        photo_alt = esc(&values.photo_alt),
        visibility_options = visibility_options(&values.visibility),
        visibility_guide = VISIBILITY_GUIDE,
        upload_block = upload_block,
    );
    page("Compor", &body).into_response()
}

pub async fn compose_page(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let (admin, token) = match require_auth(&state, &headers) {
        Ok(pair) => pair,
        Err(response) => return response,
    };
    let values = EntryForm {
        entry_type: query
            .get("type")
            .cloned()
            .unwrap_or_else(|| "note".to_string()),
        visibility: "public".to_string(),
        target: query.get("target").cloned().unwrap_or_default(),
        // Retorno do upload de mídia local (#12): a URL local e o alt
        // voltam pré-preenchidos para a operadora só salvar a entrada.
        photo_url: query.get("photo_url").cloned().unwrap_or_default(),
        photo_alt: query.get("photo_alt").cloned().unwrap_or_default(),
        ..Default::default()
    };
    entry_form(&admin, &token, "/admin/compose", &values, None, None)
}

fn slugify(text: &str) -> String {
    let mut slug = String::new();
    let mut last_dash = true;
    for ch in text.chars().take(80) {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !slug.is_empty() {
            slug.push('-');
            last_dash = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() {
        "post".to_string()
    } else {
        slug
    }
}

fn unique_slug(store: &SqliteStore, base: &str, keep: Option<&str>) -> String {
    let mut candidate = base.to_string();
    let mut suffix = 2;
    loop {
        if Some(candidate.as_str()) == keep {
            return candidate;
        }
        match store.entry_by_slug(&candidate) {
            Ok(Some(_)) => {
                candidate = format!("{base}-{suffix}");
                suffix += 1;
            }
            _ => return candidate,
        }
    }
}

fn mime_guess(url: &str) -> &'static str {
    let lower = url.to_ascii_lowercase();
    if lower.ends_with(".png") {
        "image/png"
    } else if lower.ends_with(".webp") {
        "image/webp"
    } else if lower.ends_with(".gif") {
        "image/gif"
    } else {
        "image/jpeg"
    }
}

fn apply_form(entry: &mut UniversalEntry, form: &EntryForm) -> Result<(), String> {
    entry.entry_type = match form.entry_type.as_str() {
        "note" => EntryType::Note,
        "article" => EntryType::Article,
        "photo" => EntryType::Photo,
        "reply" => EntryType::Reply,
        "like" => EntryType::Like,
        "repost" => EntryType::Repost,
        "bookmark" => EntryType::Bookmark,
        other => return Err(format!("tipo fora da primeira fatia: {other}")),
    };
    entry.title = Some(form.title.trim())
        .filter(|title| !title.is_empty())
        .map(str::to_string);
    entry.summary = Some(form.summary.trim())
        .filter(|summary| !summary.is_empty())
        .map(str::to_string);
    entry.body_markdown = form.body.clone();
    entry.tags = form
        .tags
        .split(',')
        .map(|tag| tag.trim().to_string())
        .filter(|tag| !tag.is_empty())
        .collect();
    entry.interaction = InteractionContext::default();
    let target = form.target.trim();
    if !target.is_empty() {
        match entry.entry_type {
            EntryType::Reply => entry.interaction.in_reply_to = vec![target.to_string()],
            EntryType::Like => entry.interaction.like_of = vec![target.to_string()],
            EntryType::Repost => entry.interaction.repost_of = vec![target.to_string()],
            EntryType::Bookmark => entry.interaction.bookmark_of = vec![target.to_string()],
            _ => entry.interaction.in_reply_to = vec![target.to_string()],
        }
    }
    entry.attachments = Vec::new();
    if entry.entry_type == EntryType::Photo && !form.photo_url.trim().is_empty() {
        entry.attachments.push(MediaAttachment {
            kind: MediaKind::Image,
            url: form.photo_url.trim().to_string(),
            mime_type: mime_guess(form.photo_url.trim()).to_string(),
            alt_text: Some(form.photo_alt.trim())
                .filter(|alt| !alt.is_empty())
                .map(str::to_string),
            width: None,
            height: None,
            duration_secs: None,
            sha256: None,
            blurhash: None,
        });
    }
    if form.draft.is_some() {
        entry.visibility = Visibility::Private;
        entry
            .extensions
            .insert("draft".to_string(), serde_json::Value::Bool(true));
    } else {
        entry.visibility = match form.visibility.as_str() {
            "unlisted" => Visibility::Unlisted,
            "federated_only" => Visibility::FederatedOnly,
            "followers" => Visibility::Followers,
            "private" => Visibility::Private,
            _ => Visibility::Public,
        };
        entry.extensions.remove("draft");
    }
    Ok(())
}

/// Anexo cuja URL é mídia local (`.../media/<arquivo>`): troca os
/// metadados chutados pela URL (mime por extensão, sem dimensões nem
/// hash) pelos reais do arquivo gravado, via `trama-media`. O alt é da
/// operadora e fica. URL externa não é tocada.
fn enrich_local_media(state: &AppState, entry: &mut UniversalEntry) {
    let Some(media) = &state.media else {
        return;
    };
    for attachment in &mut entry.attachments {
        let Some((_, file)) = attachment.url.rsplit_once("/media/") else {
            continue;
        };
        if file.contains('/') {
            continue;
        }
        if let Some(stored) = media.describe(file) {
            attachment.mime_type = stored.mime_type.clone();
            attachment.width = stored.width;
            attachment.height = stored.height;
            attachment.sha256 = Some(stored.sha256.clone());
        }
    }
}

/// Efeitos de publicação de uma entrada viva: webmention de saída e
/// entrega ActivityPub (Create ou Update) pelas funções existentes.
/// Rascunho e entrada privada não chamam isto — nada sai.
fn publish_effects(state: &AppState, entry: &UniversalEntry, update: bool) {
    let now = now();
    let _ = enqueue_outbound(&state.store, entry, &now);
    if let Some(profile) = ap_profile_of(&state.store) {
        let activity = if update {
            update_activity(&profile, entry, &JoajuRenderer)
        } else {
            entry_activity(&profile, entry, &JoajuRenderer)
        };
        if let Ok(Some(activity)) = activity {
            let _ = enqueue_entry_delivery(&state.store, entry, &activity, &now);
        }
    }
    if state.spawn_worker {
        crate::spawn_queue_worker(state.store.clone(), state.fetcher.clone());
        if let Some(signer) = &state.signer {
            crate::spawn_ap_delivery(state.store.clone(), state.fetcher.clone(), signer.clone());
        }
    }
}

pub async fn compose_submit(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<EntryForm>,
) -> Response {
    let (admin, token) = match require_auth(&state, &headers) {
        Ok(pair) => pair,
        Err(response) => return response,
    };
    if let Err(response) = check_csrf(&admin, &token, &form.csrf) {
        return response;
    }
    let Some(profile) = state.store.actor_profile().ok().flatten() else {
        return unavailable();
    };
    let base = profile.base_url.trim_end_matches('/');
    let seed = if !form.title.trim().is_empty() {
        form.title.trim()
    } else {
        form.body.trim()
    };
    let slug = unique_slug(&state.store, &slugify(seed), None);
    let mut entry = UniversalEntry {
        id: random_hex("entrada"),
        slug: slug.clone(),
        canonical_url: String::new(),
        entry_type: EntryType::Note,
        visibility: Visibility::Public,
        published_at: now(),
        updated_at: None,
        language: "pt-BR".to_string(),
        title: None,
        summary: None,
        body_markdown: String::new(),
        tags: Vec::new(),
        wikilinks: Vec::new(),
        attachments: Vec::new(),
        interaction: InteractionContext::default(),
        location: None,
        metadata: Default::default(),
        syndications: Vec::new(),
        extensions: Default::default(),
    };
    if let Err(message) = apply_form(&mut entry, &form) {
        let mut response = entry_form(
            &admin,
            &token,
            "/admin/compose",
            &form,
            Some(&message),
            None,
        );
        *response.status_mut() = StatusCode::UNPROCESSABLE_ENTITY;
        return response;
    }
    enrich_local_media(&state, &mut entry);
    entry.canonical_url = format!(
        "{}/{}/{}",
        base,
        entry_collection(entry.entry_type),
        entry.slug
    );
    if let Err(error) = EntryValidator::validate(&entry) {
        let mut response = entry_form(
            &admin,
            &token,
            "/admin/compose",
            &form,
            Some(&error.to_string()),
            None,
        );
        *response.status_mut() = StatusCode::UNPROCESSABLE_ENTITY;
        return response;
    }
    if let Err(error) = state.store.save_entry(&entry) {
        let mut response = entry_form(
            &admin,
            &token,
            "/admin/compose",
            &form,
            Some(&error.to_string()),
            None,
        );
        *response.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
        return response;
    }
    if is_live(&entry) {
        publish_effects(&state, &entry, false);
    }
    Redirect::to("/admin").into_response()
}

/// POST /admin/media/upload (#12, SPEC-010): recebe o arquivo do
/// compositor, grava pela `trama-media` (tipo do conteúdo, nome por
/// hash, imagem sem EXIF) e volta ao compositor com a URL local
/// pré-preenchida. Sessão e CSRF como qualquer ação do painel; sem
/// diretório de mídia configurado, erro fechado.
pub async fn media_upload(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> Response {
    let (admin, token) = match require_auth(&state, &headers) {
        Ok(pair) => pair,
        Err(response) => return response,
    };
    let mut csrf = String::new();
    let mut alt = String::new();
    let mut file_bytes: Option<axum::body::Bytes> = None;
    while let Ok(Some(field)) = multipart.next_field().await {
        match field.name() {
            Some("csrf") => csrf = field.text().await.unwrap_or_default(),
            Some("alt") => alt = field.text().await.unwrap_or_default(),
            Some("file") => file_bytes = field.bytes().await.ok(),
            _ => {
                let _ = field.bytes().await;
            }
        }
    }
    if let Err(response) = check_csrf(&admin, &token, &csrf) {
        return response;
    }
    let Some(media) = &state.media else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            page(
                "Mídia desligada",
                "<h1>Mídia local desligada</h1><p>Configure TRAMA_MEDIA_DIR \
                 (ou o padrão ao lado do banco) para enviar arquivos.</p>",
            ),
        )
            .into_response();
    };
    let Some(bytes) = file_bytes.filter(|bytes| !bytes.is_empty()) else {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            page(
                "Upload vazio",
                "<h1>Nenhum arquivo</h1><p>Escolha um arquivo para enviar.</p>",
            ),
        )
            .into_response();
    };
    let stored = match media.store(&bytes) {
        Ok(stored) => stored,
        Err(error) => {
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                page(
                    "Upload recusado",
                    &format!(
                        "<h1>Upload recusado</h1><p class=\"erro\">{}</p>\
                         <p><a href=\"/admin/compose\">Voltar ao compositor</a></p>",
                        esc(&error.to_string())
                    ),
                ),
            )
                .into_response();
        }
    };
    let base = state
        .store
        .actor_profile()
        .ok()
        .flatten()
        .map(|profile| profile.base_url.trim_end_matches('/').to_string())
        .unwrap_or_default();
    let url = format!("{base}{}", stored.url_path());
    if stored.kind == MediaKind::Image {
        Redirect::to(&format!(
            "/admin/compose?type=photo&photo_url={}&photo_alt={}",
            urlencode(&url),
            urlencode(alt.trim()),
        ))
        .into_response()
    } else {
        // Áudio/vídeo ainda não têm campo no compositor desta fatia: a
        // página mostra a URL local gravada para referência da operadora.
        page(
            "Mídia gravada",
            &format!(
                "{nav}<h1>Mídia gravada</h1>\
                 <p>URL local: <code>{}</code></p>\
                 <p>Tipo: {} · SHA-256: <code>{}</code></p>",
                esc(&url),
                esc(&stored.mime_type),
                esc(&stored.sha256),
                nav = nav(),
            ),
        )
        .into_response()
    }
}

fn form_from_entry(entry: &UniversalEntry) -> EntryForm {
    let target = entry
        .interaction
        .in_reply_to
        .first()
        .or_else(|| entry.interaction.like_of.first())
        .or_else(|| entry.interaction.repost_of.first())
        .or_else(|| entry.interaction.bookmark_of.first())
        .cloned()
        .unwrap_or_default();
    let photo = entry
        .attachments
        .iter()
        .find(|attachment| attachment.kind == MediaKind::Image);
    EntryForm {
        entry_type: entry.entry_type.as_str().to_string(),
        title: entry.title.clone().unwrap_or_default(),
        summary: entry.summary.clone().unwrap_or_default(),
        body: entry.body_markdown.clone(),
        tags: entry.tags.join(", "),
        target,
        photo_url: photo.map(|a| a.url.clone()).unwrap_or_default(),
        photo_alt: photo.and_then(|a| a.alt_text.clone()).unwrap_or_default(),
        visibility: entry.visibility.as_str().to_string(),
        draft: if is_draft(entry) {
            Some("1".to_string())
        } else {
            None
        },
        ..Default::default()
    }
}

pub async fn edit_page(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(slug): Path<String>,
) -> Response {
    let (admin, token) = match require_auth(&state, &headers) {
        Ok(pair) => pair,
        Err(response) => return response,
    };
    let entry = state.store.entry_by_slug(&slug).ok().flatten();
    let Some(entry) = entry else {
        return crate::not_found().await;
    };
    let values = form_from_entry(&entry);
    entry_form(
        &admin,
        &token,
        &format!("/admin/entries/{}/edit", entry.slug),
        &values,
        None,
        Some(&entry),
    )
}

pub async fn edit_submit(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    Form(form): Form<EntryForm>,
) -> Response {
    let (admin, token) = match require_auth(&state, &headers) {
        Ok(pair) => pair,
        Err(response) => return response,
    };
    if let Err(response) = check_csrf(&admin, &token, &form.csrf) {
        return response;
    }
    let existing = state.store.entry_by_slug(&slug).ok().flatten();
    let Some(mut entry) = existing else {
        return crate::not_found().await;
    };
    let was_live = is_live(&entry);
    let action = format!("/admin/entries/{}/edit", entry.slug);
    if let Err(message) = apply_form(&mut entry, &form) {
        let mut response = entry_form(&admin, &token, &action, &form, Some(&message), Some(&entry));
        *response.status_mut() = StatusCode::UNPROCESSABLE_ENTITY;
        return response;
    }
    enrich_local_media(&state, &mut entry);
    // Slug e URL canônica são estáveis: editar não muda endereço.
    entry.slug = slug.clone();
    entry.updated_at = Some(now());
    if let Err(error) = EntryValidator::validate(&entry) {
        let mut response = entry_form(
            &admin,
            &token,
            &action,
            &form,
            Some(&error.to_string()),
            Some(&entry),
        );
        *response.status_mut() = StatusCode::UNPROCESSABLE_ENTITY;
        return response;
    }
    if let Err(error) = state.store.save_entry(&entry) {
        let mut response = entry_form(
            &admin,
            &token,
            &action,
            &form,
            Some(&error.to_string()),
            Some(&entry),
        );
        *response.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
        return response;
    }
    if is_live(&entry) {
        publish_effects(&state, &entry, was_live);
    }
    Redirect::to("/admin").into_response()
}

#[derive(Debug, Deserialize)]
pub struct DeleteForm {
    csrf: String,
    confirm: String,
}

pub async fn delete_submit(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    Form(form): Form<DeleteForm>,
) -> Response {
    let (admin, token) = match require_auth(&state, &headers) {
        Ok(pair) => pair,
        Err(response) => return response,
    };
    if let Err(response) = check_csrf(&admin, &token, &form.csrf) {
        return response;
    }
    if form.confirm != slug {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            page(
                "Confirmação",
                "<h1>Confirmação não confere</h1><p>Digite o slug exato da entrada para excluir.</p>",
            ),
        )
            .into_response();
    }
    let entry = state.store.entry_by_slug(&slug).ok().flatten();
    let Some(entry) = entry else {
        return crate::not_found().await;
    };
    let now = now();
    // A atividade Delete é montada com a entrada ainda viva; o soft
    // delete vem depois e a entrega sai pela fila existente.
    let activity =
        ap_profile_of(&state.store).and_then(|profile| delete_activity(&profile, &entry, &now));
    let _ = state.store.delete_entry(&entry.id, &now);
    if let Some(activity) = activity {
        let _ = enqueue_entry_delivery(&state.store, &entry, &activity, &now);
        if state.spawn_worker {
            if let Some(signer) = &state.signer {
                crate::spawn_ap_delivery(
                    state.store.clone(),
                    state.fetcher.clone(),
                    signer.clone(),
                );
            }
        }
    }
    Redirect::to("/admin").into_response()
}

// ---- Caixa de reações -----------------------------------------------------

fn protocol_from_name(name: &str) -> Option<Protocol> {
    match name {
        "activity_pub" => Some(Protocol::ActivityPub),
        "indie_web" => Some(Protocol::IndieWeb),
        "nostr" => Some(Protocol::Nostr),
        "at_proto" => Some(Protocol::AtProto),
        "twtxt" => Some(Protocol::Twtxt),
        "garden" => Some(Protocol::Garden),
        "local" => Some(Protocol::Local),
        _ => None,
    }
}

fn reaction_item(
    state: &AppState,
    admin: &AdminState,
    token: &str,
    record: &trama_storage_sqlite::ReactionRecord,
) -> String {
    let reaction = &record.reaction;
    let actor = reaction
        .actor
        .name
        .clone()
        .or_else(|| reaction.actor.handle.clone())
        .or_else(|| reaction.actor.native_id.clone())
        .unwrap_or_else(|| "alguém".to_string());
    let entry_label = state
        .store
        .entry_by_id(&reaction.entry_id)
        .ok()
        .flatten()
        .map(|entry| {
            format!(
                "<a href=\"/admin/inbox/{}\">{}</a>",
                esc(&entry.id),
                esc(entry.title.as_deref().unwrap_or(&entry.slug))
            )
        })
        .unwrap_or_else(|| esc(&reaction.entry_id));
    let tomb = if record.is_tombstoned() {
        " · <strong>excluída (tombstone)</strong>"
    } else {
        ""
    };
    let content = reaction.content_html.clone().unwrap_or_default();
    let actions = if record.is_tombstoned() {
        String::new()
    } else {
        format!(
            "<form method=\"post\" action=\"/admin/reactions/{}/reply\">{}\
             <label for=\"body-{}\">Responder (só pela rede de origem: {})</label>\
             <textarea id=\"body-{}\" name=\"body\" rows=\"3\" required></textarea>\
             <button type=\"submit\">Responder</button></form>\
             <form method=\"post\" action=\"/admin/reactions/{}/delete\">{}\
             <label for=\"reason-{}\">Motivo da remoção (opcional, vai para o diário de moderação)</label>\
             <input id=\"reason-{}\" name=\"reason\">\
             <button type=\"submit\">Apagar reação (tombstone)</button></form>",
            esc(&reaction.id),
            csrf_input(admin, token),
            esc(&reaction.id),
            esc(reaction.protocol.as_str()),
            esc(&reaction.id),
            esc(&reaction.id),
            csrf_input(admin, token),
            esc(&reaction.id),
            esc(&reaction.id),
        )
    };
    format!(
        "<article><p><strong>{}</strong> · {} · {} · {}{}</p>\
         <p>Em: {}</p><div>{}</div>{}</article><hr>",
        esc(&actor),
        esc(reaction.reaction_type.as_str()),
        esc(reaction.protocol.as_str()),
        esc(&reaction.created_at),
        tomb,
        entry_label,
        content,
        actions,
    )
}

pub async fn inbox_general(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let (admin, token) = match require_auth(&state, &headers) {
        Ok(pair) => pair,
        Err(response) => return response,
    };
    let protocol = query
        .get("protocol")
        .and_then(|name| protocol_from_name(name));
    let records = state
        .store
        .recent_reaction_records(100, protocol, true)
        .unwrap_or_default()
        .into_iter()
        // Silenciar (SPEC-011): reação viva de domínio silenciado
        // some também desta visão geral — a caixa unificada por
        // entrada já filtra na consulta (#10); aqui o filtro é na
        // leitura, pelo mesmo motivo e sem apagar nada.
        .filter(|record| {
            record.is_tombstoned()
                || ![
                    record.reaction.actor.native_id.as_deref(),
                    record.reaction.actor.profile_url.as_deref(),
                ]
                .into_iter()
                .flatten()
                .any(|id| state.store.is_actor_domain_silenced(id).unwrap_or(false))
        })
        .collect::<Vec<_>>();
    let live = records.iter().filter(|r| !r.is_tombstoned()).count();
    let mut items = String::new();
    for record in &records {
        items.push_str(&reaction_item(&state, &admin, &token, record));
    }
    if records.is_empty() {
        items = "<p>Nenhuma reação por aqui.</p>".to_string();
    }
    let body = format!(
        "{nav}<h1>Caixa de reações</h1>\
         <p>{live} viva(s) de {} registro(s). Filtrar por protocolo: \
         <a href=\"/admin/inbox\">todas</a> · \
         <a href=\"/admin/inbox?protocol=activity_pub\">ActivityPub</a> · \
         <a href=\"/admin/inbox?protocol=indie_web\">IndieWeb</a></p>{items}",
        records.len(),
        nav = nav(),
    );
    page("Caixa de reações", &body).into_response()
}

pub async fn inbox_entry(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(entry_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let (admin, token) = match require_auth(&state, &headers) {
        Ok(pair) => pair,
        Err(response) => return response,
    };
    let entry = state.store.entry_by_id(&entry_id).ok().flatten();
    let Some(entry) = entry else {
        return crate::not_found().await;
    };
    let protocol = query
        .get("protocol")
        .and_then(|name| protocol_from_name(name));
    let inbox = crate::unified_inbox(
        &state.store,
        &entry.id,
        crate::InboxFilter {
            protocol,
            include_tombstoned: true,
        },
    )
    .unwrap_or(crate::UnifiedInbox {
        reactions: Vec::new(),
        counts_by_type: Vec::new(),
        counts_by_protocol: Vec::new(),
        total_live: 0,
    });
    let mut counts = String::new();
    for (kind, count) in &inbox.counts_by_type {
        if *count > 0 {
            counts.push_str(&format!("{}: {} · ", kind.as_str(), count));
        }
    }
    for (proto, count) in &inbox.counts_by_protocol {
        if *count > 0 {
            counts.push_str(&format!("{}: {} · ", proto.as_str(), count));
        }
    }
    let mut items = String::new();
    for item in &inbox.reactions {
        let record = trama_storage_sqlite::ReactionRecord {
            reaction: item.reaction.clone(),
            deleted_at: if item.tombstoned {
                Some(String::new())
            } else {
                None
            },
        };
        items.push_str(&reaction_item(&state, &admin, &token, &record));
    }
    if inbox.reactions.is_empty() {
        items = "<p>Nenhuma reação nesta entrada.</p>".to_string();
    }
    let body = format!(
        "{nav}<h1>Reações de {}</h1><p>{} viva(s). {}</p>{items}",
        esc(entry.title.as_deref().unwrap_or(&entry.slug)),
        inbox.total_live,
        counts,
        nav = nav(),
    );
    page("Reações da entrada", &body).into_response()
}

#[derive(Debug, Deserialize)]
pub struct ReplyForm {
    csrf: String,
    body: String,
}

/// Responder reação: grava a entrada `reply` local e enfileira **só**
/// pelo reply routing do #10 — nunca pelo caminho genérico de
/// publicação, que cruzaria a rede de origem.
pub async fn reaction_reply(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(reaction_id): Path<String>,
    Form(form): Form<ReplyForm>,
) -> Response {
    let (admin, token) = match require_auth(&state, &headers) {
        Ok(pair) => pair,
        Err(response) => return response,
    };
    if let Err(response) = check_csrf(&admin, &token, &form.csrf) {
        return response;
    }
    let record = state
        .store
        .reaction_record_by_id(&reaction_id)
        .ok()
        .flatten();
    let Some(record) = record else {
        return crate::not_found().await;
    };
    if record.is_tombstoned() {
        return (
            StatusCode::CONFLICT,
            page(
                "Reação excluída",
                "<h1>Reação excluída</h1><p>Não dá para responder uma reação apagada.</p>",
            ),
        )
            .into_response();
    }
    let Some(profile) = state.store.actor_profile().ok().flatten() else {
        return unavailable();
    };
    let base = profile.base_url.trim_end_matches('/');
    let reaction = record.reaction.clone();
    let slug = unique_slug(&state.store, &slugify(form.body.trim()), None);
    let mut entry = UniversalEntry {
        id: random_hex("entrada"),
        slug: slug.clone(),
        canonical_url: String::new(),
        entry_type: EntryType::Reply,
        visibility: Visibility::Public,
        published_at: now(),
        updated_at: None,
        language: "pt-BR".to_string(),
        title: None,
        summary: None,
        body_markdown: form.body.clone(),
        tags: Vec::new(),
        wikilinks: Vec::new(),
        attachments: Vec::new(),
        interaction: InteractionContext {
            in_reply_to: vec![reaction.external_id.clone()],
            ..Default::default()
        },
        location: None,
        metadata: Default::default(),
        syndications: Vec::new(),
        extensions: Default::default(),
    };
    enrich_local_media(&state, &mut entry);
    entry.canonical_url = format!(
        "{}/{}/{}",
        base,
        entry_collection(entry.entry_type),
        entry.slug
    );
    if let Err(error) = EntryValidator::validate(&entry) {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            page(
                "Resposta inválida",
                &format!(
                    "<h1>Resposta inválida</h1><p>{}</p>",
                    esc(&error.to_string())
                ),
            ),
        )
            .into_response();
    }
    if let Err(error) = state.store.save_entry(&entry) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            page(
                "Erro",
                &format!("<h1>Erro ao gravar</h1><p>{}</p>", esc(&error.to_string())),
            ),
        )
            .into_response();
    }
    let routed = crate::enqueue_reply(&state.store, &reaction, &entry, &now());
    if state.spawn_worker {
        match routed {
            Ok(crate::ReplyEnqueue::Webmention { .. }) => {
                crate::spawn_queue_worker(state.store.clone(), state.fetcher.clone());
            }
            Ok(crate::ReplyEnqueue::ActivityPub { .. }) => {
                if let Some(signer) = &state.signer {
                    crate::spawn_ap_delivery(
                        state.store.clone(),
                        state.fetcher.clone(),
                        signer.clone(),
                    );
                }
            }
            _ => {}
        }
    }
    Redirect::to(&format!("/admin/inbox/{}", reaction.entry_id)).into_response()
}

#[derive(Debug, Deserialize)]
pub struct ReactionDeleteForm {
    csrf: String,
    #[serde(default)]
    reason: String,
}

pub async fn reaction_delete(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(reaction_id): Path<String>,
    Form(form): Form<ReactionDeleteForm>,
) -> Response {
    let (admin, token) = match require_auth(&state, &headers) {
        Ok(pair) => pair,
        Err(response) => return response,
    };
    if let Err(response) = check_csrf(&admin, &token, &form.csrf) {
        return response;
    }
    let record = state
        .store
        .reaction_record_by_id(&reaction_id)
        .ok()
        .flatten();
    let Some(record) = record else {
        return crate::not_found().await;
    };
    let now = now();
    let removed = state
        .store
        .delete_reaction_at(record.reaction.protocol, &record.reaction.external_id, &now)
        .unwrap_or(false);
    if removed {
        // Remoção pela operadora vai para o diário de moderação
        // (#13, SPEC-011), com o motivo que ela escreveu.
        let reason = form.reason.trim();
        let _ = state.store.record_moderation_action(
            "remove_reaction",
            "reaction",
            &record.reaction.external_id,
            if reason.is_empty() {
                None
            } else {
                Some(reason)
            },
            &now,
        );
    }
    Redirect::to(&format!("/admin/inbox/{}", record.reaction.entry_id)).into_response()
}

// ---- Saúde da federação ---------------------------------------------------

pub async fn health_page(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let (admin, token) = match require_auth(&state, &headers) {
        Ok(pair) => pair,
        Err(response) => return response,
    };
    let counts = state.store.queue_counts().unwrap_or_default();
    let mut counts_html = String::new();
    for (status, count) in &counts {
        counts_html.push_str(&format!("<li>{}: {}</li>", status.as_str(), count));
    }
    let followers = state.store.followers(None).unwrap_or_default();
    let accepted = followers.iter().filter(|f| f.state == "accepted").count();
    let pending = followers.iter().filter(|f| f.state == "pending").count();
    let items = state.store.queue_recent(50).unwrap_or_default();
    let mut rows = String::new();
    for item in &items {
        let retry = if matches!(
            item.status,
            trama_storage_sqlite::QueueStatus::Failed | trama_storage_sqlite::QueueStatus::Dead
        ) {
            format!(
                "<form method=\"post\" action=\"/admin/queue/{}/retry\">{}\
                 <button type=\"submit\">Reenviar</button></form>",
                esc(&item.id),
                csrf_input(&admin, &token),
            )
        } else {
            String::new()
        };
        rows.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
            esc(item.protocol.as_str()),
            esc(&item.destination),
            esc(item.status.as_str()),
            item.attempts,
            esc(item.last_error.as_deref().unwrap_or("")),
            retry,
        ));
    }
    let audit = state.store.ingest_audit_recent(20).unwrap_or_default();
    let mut audit_html = String::new();
    for entry in &audit {
        audit_html.push_str(&format!(
            "<li>{} · {} · {}{}</li>",
            esc(&entry.created_at),
            esc(entry.protocol.as_str()),
            esc(&entry.outcome),
            entry
                .reason
                .as_deref()
                .map(|reason| format!(" ({})", esc(reason)))
                .unwrap_or_default(),
        ));
    }
    let body = format!(
        "{nav}<h1>Saúde da federação</h1>\
         <h2>Fila</h2><ul>{counts_html}</ul>\
         <p>Seguidoras: {accepted} aceita(s), {pending} pendente(s), {} no total.</p>\
         <table><tr><th>Protocolo</th><th>Destino</th><th>Estado</th>\
         <th>Tentativas</th><th>Último erro</th><th></th></tr>{rows}</table>\
         <h2>Últimas decisões de ingestão</h2><ul>{audit_html}</ul>",
        followers.len(),
        nav = nav(),
    );
    page("Saúde da federação", &body).into_response()
}

pub async fn queue_retry(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Form(form): Form<CsrfForm>,
) -> Response {
    let (admin, token) = match require_auth(&state, &headers) {
        Ok(pair) => pair,
        Err(response) => return response,
    };
    if let Err(response) = check_csrf(&admin, &token, &form.csrf) {
        return response;
    }
    let _ = state.store.retry_queue_item(&id, &now());
    if state.spawn_worker {
        crate::spawn_queue_worker(state.store.clone(), state.fetcher.clone());
        if let Some(signer) = &state.signer {
            crate::spawn_ap_delivery(state.store.clone(), state.fetcher.clone(), signer.clone());
        }
    }
    Redirect::to("/admin/health").into_response()
}
