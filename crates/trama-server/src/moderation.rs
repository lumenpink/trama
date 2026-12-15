//! Página e ações de moderação da operadora (ticket #13, SPEC-011):
//! bloquear/desbloquear ator e domínio com os efeitos retroativos
//! declarados, silenciar domínio (só esconde da caixa), aprovar e
//! rejeitar seguidora pendente, e o diário de ações dela.
//!
//! Toda ação é formulário autenticado com CSRF, como o resto do
//! cliente (#11), e deixa uma linha no `moderation_log` — inclusive
//! quando o efeito prático é zero (desbloquear o que não estava
//! bloqueado não registra: não houve ação).

use std::sync::Arc;

use axum::extract::{Extension, Form};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;
use trama_adapter_activitypub::{accept_activity, reject_activity};
use trama_storage_sqlite::ApFollower;

use crate::admin::{check_csrf, csrf_input, esc, nav, page, require_auth, AdminState};
use crate::{ap_profile_of, enqueue_accept, AppState};

fn now() -> String {
    trama_storage_sqlite::now_rfc3339()
}

fn reason_of(raw: &str) -> Option<&str> {
    let reason = raw.trim();
    if reason.is_empty() {
        None
    } else {
        Some(reason)
    }
}

fn bad_request(message: &str) -> Response {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        page(
            "Moderação",
            &format!(
                "<h1>Pedido inválido</h1><p class=\"erro\">{}</p>\
                 <p><a href=\"/admin/moderation\">Voltar à moderação</a></p>",
                esc(message)
            ),
        ),
    )
        .into_response()
}

fn auth(
    state: &AppState,
    headers: &HeaderMap,
    csrf: &str,
) -> Result<(AdminState, String), Response> {
    let (admin, token) = require_auth(state, headers)?;
    check_csrf(&admin, &token, csrf)?;
    Ok((admin, token))
}

// ---- Página ---------------------------------------------------------------

pub async fn moderation_page(
    Extension(state): Extension<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    let (admin, token) = match require_auth(&state, &headers) {
        Ok(pair) => pair,
        Err(response) => return response,
    };
    let csrf = csrf_input(&admin, &token);

    // Seguidoras pendentes: aprovar/rejeitar só faz sentido com
    // aprovação manual ligada, mas pendente antiga aparece de qualquer
    // jeito — a operadora resolve, não fica refém da configuração.
    let pending = state.store.followers(Some("pending")).unwrap_or_default();
    let mut pending_html = String::new();
    if pending.is_empty() {
        pending_html = "<p>Nenhuma seguidora esperando aprovação.</p>".to_string();
    }
    for follower in &pending {
        pending_html.push_str(&format!(
            "<tr><td>{}</td>\
             <td><form method=\"post\" action=\"/admin/moderation/followers/approve\">{csrf}\
             <input type=\"hidden\" name=\"actor_uri\" value=\"{}\">\
             <button type=\"submit\">Aprovar</button></form></td>\
             <td><form method=\"post\" action=\"/admin/moderation/followers/reject\">{csrf}\
             <input type=\"hidden\" name=\"actor_uri\" value=\"{}\">\
             <label>Motivo (opcional) <input name=\"reason\"></label>\
             <button type=\"submit\">Rejeitar</button></form></td></tr>",
            esc(&follower.actor_uri),
            esc(&follower.actor_uri),
            esc(&follower.actor_uri),
            csrf = csrf,
        ));
    }

    let blocklist = state.store.blocklist().unwrap_or_default();
    let mut blocklist_html = String::new();
    if blocklist.is_empty() {
        blocklist_html = "<p>Blocklist vazia.</p>".to_string();
    }
    for entry in &blocklist {
        blocklist_html.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td>\
             <td><form method=\"post\" action=\"/admin/moderation/unblock\">{csrf}\
             <input type=\"hidden\" name=\"kind\" value=\"{}\">\
             <input type=\"hidden\" name=\"value\" value=\"{}\">\
             <button type=\"submit\">Desbloquear</button></form></td></tr>",
            esc(&entry.kind),
            esc(&entry.value),
            esc(entry.reason.as_deref().unwrap_or("")),
            esc(&entry.created_at),
            esc(&entry.kind),
            esc(&entry.value),
            csrf = csrf,
        ));
    }

    let silenced = state.store.silenced_domains().unwrap_or_default();
    let mut silenced_html = String::new();
    if silenced.is_empty() {
        silenced_html = "<p>Nenhum domínio silenciado.</p>".to_string();
    }
    for domain in &silenced {
        silenced_html.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td>{}</td>\
             <td><form method=\"post\" action=\"/admin/moderation/unsilence\">{csrf}\
             <input type=\"hidden\" name=\"value\" value=\"{}\">\
             <button type=\"submit\">Tirar o silêncio</button></form></td></tr>",
            esc(&domain.domain),
            esc(domain.reason.as_deref().unwrap_or("")),
            esc(&domain.created_at),
            esc(&domain.domain),
            csrf = csrf,
        ));
    }

    let accepted = state.store.followers(Some("accepted")).unwrap_or_default();
    let mut followers_html = String::new();
    if accepted.is_empty() {
        followers_html = "<p>Nenhuma seguidora aceita ainda.</p>".to_string();
    }
    for follower in &accepted {
        followers_html.push_str(&format!(
            "<tr><td>{}</td>\
             <td><form method=\"post\" action=\"/admin/moderation/block\">{csrf}\
             <input type=\"hidden\" name=\"kind\" value=\"actor\">\
             <input type=\"hidden\" name=\"value\" value=\"{}\">\
             <label>Motivo (opcional) <input name=\"reason\"></label>\
             <button type=\"submit\">Bloquear e encerrar seguidora</button></form></td></tr>",
            esc(&follower.actor_uri),
            esc(&follower.actor_uri),
            csrf = csrf,
        ));
    }

    let log = state.store.moderation_log_recent(100).unwrap_or_default();
    let mut log_html = String::new();
    if log.is_empty() {
        log_html = "<p>Nenhuma ação de moderação registrada.</p>".to_string();
    }
    for action in &log {
        log_html.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
            esc(&action.created_at),
            esc(&action.action),
            esc(&action.target_kind),
            esc(&action.target),
            esc(action.reason.as_deref().unwrap_or("")),
        ));
    }

    let body = format!(
        "{nav}<h1>Moderação</h1>\
         <p>Bloquear é destrutivo: a ingestão futura é descartada, as reações \
         que já entraram viram tombstone e desbloquear não as traz de volta. \
         Silenciar só esconde o domínio da caixa, sem apagar nem rejeitar \
         nada — tirar o silêncio devolve tudo como estava.</p>\
         <h2>Seguidoras pendentes</h2>\
         <table><tr><th>Ator</th><th></th><th></th></tr>{pending_html}</table>\
         <h2>Bloquear</h2>\
         <form method=\"post\" action=\"/admin/moderation/block\">{csrf}\
         <label for=\"kind\">Tipo de alvo</label>\
         <select id=\"kind\" name=\"kind\">\
         <option value=\"actor\">ator</option><option value=\"domain\">domínio</option></select>\
         <label for=\"value\">Ator (URI) ou domínio</label>\
         <input id=\"value\" name=\"value\" required>\
         <label for=\"reason\">Motivo (opcional)</label>\
         <input id=\"reason\" name=\"reason\">\
         <button type=\"submit\">Bloquear</button></form>\
         <h2>Blocklist atual</h2>\
         <table><tr><th>Tipo</th><th>Alvo</th><th>Motivo</th><th>Desde</th><th></th></tr>\
         {blocklist_html}</table>\
         <h2>Silenciar domínio</h2>\
         <form method=\"post\" action=\"/admin/moderation/silence\">{csrf}\
         <label for=\"silence_value\">Domínio</label>\
         <input id=\"silence_value\" name=\"value\" required>\
         <label for=\"silence_reason\">Motivo (opcional)</label>\
         <input id=\"silence_reason\" name=\"reason\">\
         <button type=\"submit\">Silenciar</button></form>\
         <h2>Domínios silenciados</h2>\
         <table><tr><th>Domínio</th><th>Motivo</th><th>Desde</th><th></th></tr>\
         {silenced_html}</table>\
         <h2>Seguidoras aceitas</h2>\
         <table><tr><th>Ator</th><th></th></tr>{followers_html}</table>\
         <h2>Diário de moderação</h2>\
         <table><tr><th>Quando</th><th>Ação</th><th>Tipo</th><th>Alvo</th><th>Motivo</th></tr>\
         {log_html}</table>",
        nav = nav(),
        csrf = csrf,
    );
    page("Moderação", &body).into_response()
}

// ---- Ações ----------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct BlockForm {
    csrf: String,
    kind: String,
    value: String,
    #[serde(default)]
    reason: String,
}

#[derive(Debug, Deserialize)]
pub struct TargetForm {
    csrf: String,
    #[serde(default)]
    kind: String,
    value: String,
    #[serde(default)]
    reason: String,
}

/// Bloquear ator ou domínio, com os efeitos retroativos da SPEC-011:
/// ator — tombstoneia as reações vivas dele e encerra a seguidora;
/// domínio — tombstoneia as reações do domínio e cancela as entregas
/// pendentes para ele. O diário registra o tamanho do efeito no
/// motivo? Não: motivo é o dela; o efeito é consequência, não motivo.
pub async fn block_submit(
    Extension(state): Extension<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<BlockForm>,
) -> Response {
    if let Err(response) = auth(&state, &headers, &form.csrf) {
        return response;
    }
    let kind = form.kind.as_str();
    if kind != "actor" && kind != "domain" {
        return bad_request("Tipo de alvo precisa ser ator ou domínio.");
    }
    let value = form.value.trim();
    if value.is_empty() {
        return bad_request("Alvo vazio não bloqueia ninguém.");
    }
    let now = now();
    let reason = reason_of(&form.reason);
    if state.store.block(kind, value, reason, &now).is_err() {
        return bad_request("Não consegui gravar o bloqueio.");
    }
    if kind == "actor" {
        let _ = state.store.tombstone_reactions_by_actor(value, &now);
        let _ = state.store.remove_follower(value);
        let _ = state.store.clear_pending_follow(value);
    } else {
        let _ = state.store.tombstone_reactions_by_domain(value, &now);
        let _ = state.store.cancel_queue_items_for_domain(
            value,
            "entrega cancelada: domínio bloqueado pela moderação",
            &now,
        );
    }
    let _ = state.store.record_moderation_action(
        if kind == "actor" {
            "block_actor"
        } else {
            "block_domain"
        },
        kind,
        value,
        reason,
        &now,
    );
    Redirect::to("/admin/moderation").into_response()
}

pub async fn unblock_submit(
    Extension(state): Extension<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<TargetForm>,
) -> Response {
    if let Err(response) = auth(&state, &headers, &form.csrf) {
        return response;
    }
    let kind = if form.kind == "domain" {
        "domain"
    } else {
        "actor"
    };
    let value = form.value.trim();
    // Desbloquear não ressuscita tombstone (SPEC-011): só a regra de
    // ingestão futura sai. Sem bloqueio existente, nada a registrar.
    if state.store.unblock(kind, value).unwrap_or(false) {
        let _ = state.store.record_moderation_action(
            if kind == "actor" {
                "unblock_actor"
            } else {
                "unblock_domain"
            },
            kind,
            value,
            None,
            &now(),
        );
    }
    Redirect::to("/admin/moderation").into_response()
}

pub async fn silence_submit(
    Extension(state): Extension<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<TargetForm>,
) -> Response {
    if let Err(response) = auth(&state, &headers, &form.csrf) {
        return response;
    }
    let value = form.value.trim();
    if value.is_empty() {
        return bad_request("Domínio vazio não silencia ninguém.");
    }
    let now = now();
    let reason = reason_of(&form.reason);
    if state.store.silence_domain(value, reason, &now).is_err() {
        return bad_request("Não consegui gravar o silêncio.");
    }
    let _ = state
        .store
        .record_moderation_action("silence_domain", "domain", value, reason, &now);
    Redirect::to("/admin/moderation").into_response()
}

pub async fn unsilence_submit(
    Extension(state): Extension<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<TargetForm>,
) -> Response {
    if let Err(response) = auth(&state, &headers, &form.csrf) {
        return response;
    }
    let value = form.value.trim();
    if state.store.unsilence_domain(value).unwrap_or(false) {
        let _ =
            state
                .store
                .record_moderation_action("unsilence_domain", "domain", value, None, &now());
    }
    Redirect::to("/admin/moderation").into_response()
}

#[derive(Debug, Deserialize)]
pub struct FollowerForm {
    csrf: String,
    actor_uri: String,
    #[serde(default)]
    reason: String,
}

fn pending_follower(state: &AppState, actor_uri: &str) -> Option<ApFollower> {
    state
        .store
        .followers(Some("pending"))
        .ok()?
        .into_iter()
        .find(|follower| follower.actor_uri == actor_uri)
}

/// Aprovar: marca aceita e enfileira o `Accept` montado sobre o
/// `Follow` guardado. Sem `Follow` guardado (pedido anterior ao #13),
/// aprova localmente e nenhum `Accept` sai — declarado na SPEC-011:
/// não se inventa atividade com id chutado.
pub async fn follower_approve(
    Extension(state): Extension<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<FollowerForm>,
) -> Response {
    if let Err(response) = auth(&state, &headers, &form.csrf) {
        return response;
    }
    let Some(follower) = pending_follower(&state, form.actor_uri.trim()) else {
        return bad_request("Seguidora pendente não encontrada.");
    };
    let now = now();
    if let (Some(profile), Some(saved)) = (
        ap_profile_of(&state.store),
        state
            .store
            .pending_follow(&follower.actor_uri)
            .ok()
            .flatten(),
    ) {
        if let Ok(follow) = serde_json::from_str::<serde_json::Value>(&saved) {
            if let Some(accept) = accept_activity(&profile, &follow) {
                let _ = enqueue_accept(&state.store, &follower.inbox_url, &accept, &now);
            }
        }
    }
    let _ = state.store.upsert_follower(&ApFollower {
        state: "accepted".to_string(),
        updated_at: now.clone(),
        ..follower.clone()
    });
    let _ = state.store.clear_pending_follow(&follower.actor_uri);
    let _ = state.store.record_moderation_action(
        "approve_follower",
        "follower",
        &follower.actor_uri,
        None,
        &now,
    );
    if state.spawn_worker {
        if let Some(signer) = &state.signer {
            crate::spawn_ap_delivery(state.store.clone(), state.fetcher.clone(), signer.clone());
        }
    }
    Redirect::to("/admin/moderation").into_response()
}

/// Rejeitar: enfileira o `Reject` sobre o `Follow` guardado, remove a
/// seguidora e limpa o pedido. Rejeitada não fica em estado escondido:
/// some do grafo, e um `Follow` novo dela é um pedido novo.
pub async fn follower_reject(
    Extension(state): Extension<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<FollowerForm>,
) -> Response {
    if let Err(response) = auth(&state, &headers, &form.csrf) {
        return response;
    }
    let Some(follower) = pending_follower(&state, form.actor_uri.trim()) else {
        return bad_request("Seguidora pendente não encontrada.");
    };
    let now = now();
    if let (Some(profile), Some(saved)) = (
        ap_profile_of(&state.store),
        state
            .store
            .pending_follow(&follower.actor_uri)
            .ok()
            .flatten(),
    ) {
        if let Ok(follow) = serde_json::from_str::<serde_json::Value>(&saved) {
            if let Some(reject) = reject_activity(&profile, &follow) {
                // `enqueue_accept` é o enfileirador de atividade sem
                // entrada para a inbox do ator; o nome é do #9, a
                // função é genérica (destino `ap:{inbox}#{id}`).
                let _ = enqueue_accept(&state.store, &follower.inbox_url, &reject, &now);
            }
        }
    }
    let _ = state.store.remove_follower(&follower.actor_uri);
    let _ = state.store.clear_pending_follow(&follower.actor_uri);
    let _ = state.store.record_moderation_action(
        "reject_follower",
        "follower",
        &follower.actor_uri,
        reason_of(&form.reason),
        &now,
    );
    if state.spawn_worker {
        if let Some(signer) = &state.signer {
            crate::spawn_ap_delivery(state.store.clone(), state.fetcher.clone(), signer.clone());
        }
    }
    Redirect::to("/admin/moderation").into_response()
}
