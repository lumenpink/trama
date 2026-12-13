//! Inbox ActivityPub (ticket #9): `POST /ap/inbox` e
//! `POST /ap/shared-inbox`, o mesmo handler — shared inbox é só o
//! endereço que instância grande usa para o lote, a atividade é a mesma.
//!
//! Ordem das barreiras, na ordem do ADR-004, e nenhuma é pulável:
//!
//! 1. **Blocklist antes de rede**: ator/domínio bloqueado recebe 403 sem
//!    gastar fetch nem assinatura.
//! 2. **Resolução do ator**: cache local de 24h (ADR-004) ou busca do
//!    documento via fetcher guardado anti-SSRF — com WebFinger antes
//!    quando o ator vem como `acct:` — e fetch assinado se a instância
//!    remota estiver em modo seguro. O documento precisa dizer o mesmo
//!    `id` que a atividade alega.
//! 3. **Assinatura obrigatória** draft-cavage `rsa-sha256` cobrindo
//!    `(request-target) host date digest`, digest conferindo com o corpo
//!    exato, `date` dentro da janela de ±5 minutos (replay velho não
//!    entra), `keyId` do próprio ator. Falha com ator de cache ganha
//!    **uma** rebusca do documento (rotação de chave é rotina no
//!    Fediverso) e uma nova verificação; falhou de novo, 401.
//! 4. **Idempotência**: atividade com `id` já processado devolve 202 sem
//!    tocar em nada — replay legítimo de instância que não viu o
//!    primeiro 202 não duplica reação, seguidora nem Accept.
//! 5. **Dispatch**: Follow/Undo viram grafo local e Accept enfileirado;
//!    Create/Update/Like/Announce/Delete viram `UniversalReaction` pelo
//!    pipeline do ADR-004 (alvo resolvido por URL canônica, sindicação ou
//!    reação pai; alvo inexistente é **descartado em silêncio** com 202,
//!    sem gravar lixo e sem virar oráculo de existência); Block remoto
//!    vira blocklist local do ator e encerra a relação de seguidora.
//!
//! Reação ingerida nunca entra na fila de saída (barreira de eco do
//! ADR-004): a única coisa enfileirada aqui é o `Accept` de Follow, que
//! é ato nosso, não eco de terceiro.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Json, Response};
use rand::rngs::OsRng;
use rand::RngCore;
use serde_json::Value;
use trama_adapter_activitypub::{
    accept_activity, build_signing_string, digest_matches, parse_actor_document, parse_http_date,
    parse_signature_header, value_id, verify_rsa_sha256, webfinger_self_href, ApProfile,
    RemoteActorDoc, REQUIRED_POST_HEADERS,
};
use trama_adapter_indieweb::sanitize_html;
use trama_core::{Protocol, ReactionActor, ReactionType, UniversalReaction};
use trama_storage_sqlite::{RemoteActor, SqliteStore};
use url::Url;

use crate::ap_delivery::{enqueue_accept, fetch_remote_document};
use crate::{unavailable, AppState};

/// Janela do `date` assinado: ±5 minutos. Relógio de instância remota
/// fora disto é replay ou máquina quebrada; os dois ficam de fora.
pub(crate) const DATE_WINDOW_SECS: i64 = 300;

/// TTL do cache de atores remotos (ADR-004: 24h).
const KEY_CACHE_TTL_SECS: i64 = 24 * 3600;

/// Teto do corpo de uma atividade aceita na porta.
const MAX_ACTIVITY_BYTES: usize = 1024 * 1024;

/// Teto de caracteres do conteúdo de uma reação ingerida (o mesmo teto
/// declarado no Webmention, #7).
const MAX_CONTENT_CHARS: usize = 10_000;

fn random_id(prefix: &str) -> String {
    let mut bytes = [0u8; 16];
    OsRng.fill_bytes(&mut bytes);
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("{prefix}-{hex}")
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

fn error_response(status: StatusCode, message: &str) -> Response {
    (status, Json(serde_json::json!({ "error": message }))).into_response()
}

fn accepted(extra: Option<(&str, &str)>) -> Response {
    let mut body = serde_json::json!({ "status": "accepted" });
    if let Some((key, value)) = extra {
        body[key] = Value::String(value.to_string());
    }
    (StatusCode::ACCEPTED, Json(body)).into_response()
}

/// POST /ap/inbox e /ap/shared-inbox.
pub(crate) async fn inbox(
    State(state): State<Arc<AppState>>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(profile) = crate::activitypub::ap_profile(&state) else {
        return unavailable();
    };
    if body.len() > MAX_ACTIVITY_BYTES {
        return error_response(StatusCode::PAYLOAD_TOO_LARGE, "atividade maior que o teto");
    }
    let activity: Value = match serde_json::from_slice(&body) {
        Ok(activity) => activity,
        Err(_) => return error_response(StatusCode::BAD_REQUEST, "corpo não é JSON"),
    };
    let Some(actor_ref) = activity.get("actor").and_then(value_id) else {
        return error_response(StatusCode::BAD_REQUEST, "atividade sem actor");
    };

    // Auto-eco: atividade assinada por nós mesmos voltando pela porta é
    // eco de sindicação, não interação (ADR-004). Nem processa.
    if actor_ref == profile.actor_uri() {
        return accepted(Some(("detail", "auto-eco ignorado")));
    }
    // Barreira 1: blocklist antes de qualquer rede.
    if state.store.is_blocked(&actor_ref).unwrap_or(false) {
        return error_response(StatusCode::FORBIDDEN, "ator bloqueado");
    }

    let now = trama_storage_sqlite::now_rfc3339();
    let unix = now_unix();
    let path = uri
        .path_and_query()
        .map(|part| part.as_str().to_string())
        .unwrap_or_else(|| uri.path().to_string());

    // Barreiras 2+3: resolver o ator e verificar a assinatura.
    let resolved = match resolve_actor(&state, &actor_ref, unix, &now).await {
        Ok(resolved) => resolved,
        Err(why) => {
            eprintln!("trama inbox: ator {actor_ref} não resolvido: {why}");
            return error_response(StatusCode::UNAUTHORIZED, "ator não resolvido");
        }
    };
    let mut doc = resolved.doc;
    if let Err(why) = verify(&headers, &path, &body, &doc, unix) {
        if !resolved.from_cache {
            eprintln!("trama inbox: assinatura de {actor_ref} recusada: {why}");
            return error_response(StatusCode::UNAUTHORIZED, "assinatura inválida");
        }
        // Chave de cache pode ter rotacionado: uma rebusca, uma nova
        // verificação. Segunda falha é recusa definitiva.
        match fetch_actor_doc(&state, &doc.id, unix, &now).await {
            Ok(fresh) => {
                if verify(&headers, &path, &body, &fresh, unix).is_err() {
                    eprintln!("trama inbox: assinatura de {actor_ref} recusada após rebusca");
                    return error_response(StatusCode::UNAUTHORIZED, "assinatura inválida");
                }
                doc = fresh;
            }
            Err(_) => {
                return error_response(StatusCode::UNAUTHORIZED, "assinatura inválida");
            }
        }
    }
    // O documento manda: ator bloqueado pelo id canônico (a referência
    // podia ser acct: de domínio bloqueado) também fica de fora.
    if doc.id != actor_ref && state.store.is_blocked(&doc.id).unwrap_or(false) {
        return error_response(StatusCode::FORBIDDEN, "ator bloqueado");
    }

    // Barreira 4: idempotência por id da atividade.
    let activity_id = activity
        .get("id")
        .and_then(Value::as_str)
        .map(str::to_string);
    if let Some(id) = &activity_id {
        if state.store.activity_processed(id).unwrap_or(false) {
            return accepted(Some(("detail", "já processada")));
        }
    }

    // Barreira 5: dispatch.
    match dispatch(&state.store, &profile, &doc, &activity, &now) {
        Ok(()) => {
            if let Some(id) = &activity_id {
                let kind = activity
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("desconhecida");
                let _ = state.store.record_processed_activity(id, kind, &now);
            }
            if state.spawn_worker {
                if let Some(signer) = &state.signer {
                    crate::spawn_ap_delivery(
                        state.store.clone(),
                        state.fetcher.clone(),
                        signer.clone(),
                    );
                }
            }
            accepted(None)
        }
        Err(why) => {
            eprintln!("trama inbox: dispatch falhou para {actor_ref}: {why}");
            error_response(StatusCode::INTERNAL_SERVER_ERROR, "falha ao processar")
        }
    }
}

/// Ator resolvido e de onde veio a chave.
struct Resolved {
    doc: RemoteActorDoc,
    from_cache: bool,
}

fn doc_from_row(row: &RemoteActor) -> RemoteActorDoc {
    RemoteActorDoc {
        id: row.actor_uri.clone(),
        kind: "Person".to_string(),
        preferred_username: row
            .handle
            .as_ref()
            .and_then(|handle| handle.split('@').nth(1))
            .map(str::to_string),
        name: row.name.clone(),
        inbox: row.inbox_url.clone(),
        shared_inbox: row.shared_inbox_url.clone(),
        public_key_pem: row.public_key_pem.clone(),
        public_key_id: row.public_key_id.clone(),
        url: row.profile_url.clone(),
        icon_url: row.avatar_url.clone(),
    }
}

fn row_from_doc(doc: &RemoteActorDoc, now: &str) -> RemoteActor {
    RemoteActor {
        actor_uri: doc.id.clone(),
        inbox_url: doc.inbox.clone(),
        shared_inbox_url: doc.shared_inbox.clone(),
        public_key_pem: doc.public_key_pem.clone(),
        public_key_id: doc.public_key_id.clone(),
        name: doc.name.clone(),
        handle: doc.handle(),
        profile_url: doc.url.clone().or_else(|| Some(doc.id.clone())),
        avatar_url: doc.icon_url.clone(),
        fetched_at: now.to_string(),
        updated_at: now.to_string(),
    }
}

/// Resolve o ator: `acct:` passa por WebFinger; URL vai ao cache (fresco
/// < 24h) ou à busca guardada do documento.
async fn resolve_actor(
    state: &AppState,
    actor_ref: &str,
    unix: i64,
    now: &str,
) -> Result<Resolved, String> {
    let actor_url = if let Some(acct) = actor_ref.strip_prefix("acct:") {
        let host = acct
            .rsplit('@')
            .next()
            .filter(|host| !host.is_empty())
            .ok_or("acct sem domínio")?;
        let mut wf_url = Url::parse(&format!("https://{host}/.well-known/webfinger"))
            .map_err(|e| e.to_string())?;
        wf_url.query_pairs_mut().append_pair("resource", actor_ref);
        let response = fetch_remote_document(&state.fetcher, state.signer.as_ref(), &wf_url, unix)
            .await
            .map_err(|error| error.to_string())?;
        if response.status != 200 {
            return Err(format!("webfinger respondeu {}", response.status));
        }
        let document: Value =
            serde_json::from_slice(&response.body).map_err(|error| error.to_string())?;
        webfinger_self_href(&document).ok_or("webfinger sem link self")?
    } else {
        actor_ref.to_string()
    };

    if let Ok(Some(row)) = state.store.remote_actor(&actor_url) {
        let fresh = trama_storage_sqlite::unix_from_rfc3339(&row.fetched_at)
            .map(|fetched| unix - fetched < KEY_CACHE_TTL_SECS)
            .unwrap_or(false);
        if fresh {
            return Ok(Resolved {
                doc: doc_from_row(&row),
                from_cache: true,
            });
        }
    }
    let doc = fetch_actor_doc(state, &actor_url, unix, now).await?;
    Ok(Resolved {
        doc,
        from_cache: false,
    })
}

/// Busca o documento do actor pela guarda anti-SSRF (com fetch assinado
/// se preciso), confere que o `id` é o pedido e atualiza o cache.
async fn fetch_actor_doc(
    state: &AppState,
    actor_url: &str,
    unix: i64,
    now: &str,
) -> Result<RemoteActorDoc, String> {
    let url = Url::parse(actor_url).map_err(|error| error.to_string())?;
    let response = fetch_remote_document(&state.fetcher, state.signer.as_ref(), &url, unix)
        .await
        .map_err(|error| error.to_string())?;
    if response.status != 200 {
        return Err(format!("actor respondeu {}", response.status));
    }
    let document: Value =
        serde_json::from_slice(&response.body).map_err(|error| error.to_string())?;
    let doc = parse_actor_document(&document).ok_or("documento de actor incompleto")?;
    // O documento precisa ser de quem foi pedido: endpoint comprometido
    // não troca a identidade debaixo da assinatura.
    if doc.id.trim_end_matches('/') != actor_url.trim_end_matches('/') {
        return Err(format!("documento é de {}, não de {actor_url}", doc.id));
    }
    let _ = state.store.upsert_remote_actor(&row_from_doc(&doc, now));
    Ok(doc)
}

/// Verificação draft-cavage completa contra o documento do actor.
fn verify(
    headers: &HeaderMap,
    path: &str,
    body: &[u8],
    doc: &RemoteActorDoc,
    unix: i64,
) -> Result<(), String> {
    let signature_value = headers
        .get("signature")
        .and_then(|value| value.to_str().ok())
        .ok_or("sem cabeçalho Signature")?;
    let parsed = parse_signature_header(signature_value);
    match parsed.algorithm.as_deref() {
        Some("rsa-sha256") | Some("hs2019") | None => {}
        Some(other) => return Err(format!("algoritmo não suportado: {other}")),
    }
    let key_id = parsed.key_id.ok_or("Signature sem keyId")?;
    // A chave precisa ser do ator da atividade — keyId de terceiro com
    // assinatura válida dele é personificação, não federação.
    if let Some(expected) = &doc.public_key_id {
        if key_id != *expected {
            return Err("keyId não é a chave do ator".to_string());
        }
    } else if key_id.split('#').next() != Some(doc.id.as_str()) {
        return Err("keyId não pertence ao ator".to_string());
    }
    for required in REQUIRED_POST_HEADERS {
        if !parsed.headers.iter().any(|name| name == required) {
            return Err(format!("assinatura não cobre {required}"));
        }
    }
    let header_text = |name: &str| -> Option<String> {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string)
    };
    let date = header_text("date").ok_or("sem cabeçalho Date")?;
    let date_unix = parse_http_date(&date).ok_or("Date ilegível")?;
    if (unix - date_unix).abs() > DATE_WINDOW_SECS {
        return Err("Date fora da janela de ±5 minutos".to_string());
    }
    let digest = header_text("digest").ok_or("sem cabeçalho Digest")?;
    if !digest_matches(&digest, body) {
        return Err("Digest não confere com o corpo".to_string());
    }
    let signature = parsed.signature.ok_or("Signature sem assinatura")?;
    let signing = build_signing_string("post", path, &parsed.headers, &|name: &str| {
        header_text(name)
    })
    .ok_or("não montei o texto de verificação")?;
    if verify_rsa_sha256(&doc.public_key_pem, signing.as_bytes(), &signature) {
        Ok(())
    } else {
        Err("assinatura RSA não confere".to_string())
    }
}

// ---- Dispatch ------------------------------------------------------------

fn text(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

fn dispatch(
    store: &SqliteStore,
    profile: &ApProfile,
    doc: &RemoteActorDoc,
    activity: &Value,
    now: &str,
) -> Result<(), String> {
    let kind = text(activity, "type").unwrap_or_default();
    match kind.as_str() {
        "Follow" => follow(store, profile, doc, activity, now),
        "Undo" => undo(store, doc, activity, now),
        "Create" | "Update" => create_or_update(store, profile, doc, activity, now),
        "Like" => simple_reaction(store, profile, doc, activity, ReactionType::Like, now),
        "Announce" => simple_reaction(store, profile, doc, activity, ReactionType::Repost, now),
        "Delete" => delete(store, doc, activity, now),
        "Block" => {
            // Decisão declarada: Block remoto vira blocklist local do
            // ator (não do domínio inteiro) e encerra a seguidora.
            store
                .block("actor", &doc.id, Some("Block recebido pelo inbox"), now)
                .map_err(|error| error.to_string())?;
            store
                .remove_follower(&doc.id)
                .map_err(|error| error.to_string())?;
            Ok(())
        }
        // Accept/Reject de Follow nosso (ainda não seguimos ninguém),
        // Flag, Move, e o resto do zoológico: registra e ignora.
        other => {
            eprintln!("trama inbox: atividade {other} de {} ignorada", doc.id);
            Ok(())
        }
    }
}

fn follow(
    store: &SqliteStore,
    profile: &ApProfile,
    doc: &RemoteActorDoc,
    activity: &Value,
    now: &str,
) -> Result<(), String> {
    let object = activity.get("object").and_then(value_id);
    if object.as_deref() != Some(profile.actor_uri().as_str()) {
        // Follow para outra pessoa desta instância: single-tenant, não
        // é conosco — ignora sem erro (instância remota agrupa mal às
        // vezes; 202 já foi respondido na porta de verificação).
        return Ok(());
    }
    let existing = store
        .followers(None)
        .map_err(|error| error.to_string())?
        .into_iter()
        .find(|follower| follower.actor_uri == doc.id);
    let state = if profile.manually_approves_followers {
        // Aprovação manual: fica pendente até o cliente (#11) ter fila
        // de aprovação; sem Accept por enquanto, por desenho.
        existing
            .as_ref()
            .map(|follower| follower.state.clone())
            .filter(|state| state == "accepted")
            .unwrap_or_else(|| "pending".to_string())
    } else {
        "accepted".to_string()
    };
    store
        .upsert_follower(&trama_storage_sqlite::ApFollower {
            actor_uri: doc.id.clone(),
            inbox_url: doc.inbox.clone(),
            shared_inbox_url: doc.shared_inbox.clone(),
            state: state.clone(),
            followed_at: existing
                .map(|follower| follower.followed_at)
                .unwrap_or_else(|| now.to_string()),
            updated_at: now.to_string(),
        })
        .map_err(|error| error.to_string())?;
    if state == "accepted" {
        if let Some(accept) = accept_activity(profile, activity) {
            enqueue_accept(store, &doc.inbox, &accept, now)?;
        }
    }
    Ok(())
}

fn undo(
    store: &SqliteStore,
    doc: &RemoteActorDoc,
    activity: &Value,
    now: &str,
) -> Result<(), String> {
    let Some(object) = activity.get("object") else {
        return Ok(());
    };
    match object {
        Value::Object(_) => {
            let inner_type = text(object, "type").unwrap_or_default();
            match inner_type.as_str() {
                "Follow" => {
                    store
                        .remove_follower(&doc.id)
                        .map_err(|error| error.to_string())?;
                }
                "Like" | "Announce" => {
                    if let Some(inner_id) = text(object, "id") {
                        store
                            .delete_reaction_at(Protocol::ActivityPub, &inner_id, now)
                            .map_err(|error| error.to_string())?;
                    }
                }
                "Block" => {
                    store
                        .unblock("actor", &doc.id)
                        .map_err(|error| error.to_string())?;
                }
                _ => {}
            }
        }
        // Undo por referência (só o id da atividade desfeita): melhor
        // esforço — tombstone da reação com esse external_id, se houver.
        Value::String(id) => {
            store
                .delete_reaction_at(Protocol::ActivityPub, id, now)
                .map_err(|error| error.to_string())?;
        }
        _ => {}
    }
    Ok(())
}

/// Resolve o alvo local de uma interação: URL canônica direta, índice de
/// sindicações, ou reação conhecida (resposta a resposta herda a entrada
/// da raiz e ganha a reação pai). `None` é alvo de outra casa.
fn resolve_target(
    store: &SqliteStore,
    target: &str,
) -> Result<Option<(String, Option<String>)>, String> {
    if let Some(entry) = store
        .entry_by_canonical_url(target)
        .map_err(|error| error.to_string())?
    {
        return Ok(Some((entry.id, None)));
    }
    if let Some(entry_id) = store
        .resolve_syndication(Protocol::ActivityPub, target)
        .map_err(|error| error.to_string())?
    {
        return Ok(Some((entry_id, None)));
    }
    if let Some(parent) = store
        .reaction_by_external(Protocol::ActivityPub, target)
        .map_err(|error| error.to_string())?
    {
        return Ok(Some((parent.entry_id, Some(parent.id))));
    }
    Ok(None)
}

fn reaction_actor(doc: &RemoteActorDoc) -> ReactionActor {
    ReactionActor {
        native_id: Some(doc.id.clone()),
        name: doc.name.clone(),
        handle: doc.handle(),
        profile_url: doc.url.clone().or_else(|| Some(doc.id.clone())),
        avatar_url: doc.icon_url.clone(),
    }
}

fn create_or_update(
    store: &SqliteStore,
    profile: &ApProfile,
    doc: &RemoteActorDoc,
    activity: &Value,
    now: &str,
) -> Result<(), String> {
    let Some(object) = activity.get("object").filter(|object| object.is_object()) else {
        return Ok(());
    };
    let object_type = text(object, "type").unwrap_or_default();
    if !matches!(object_type.as_str(), "Note" | "Article") {
        return Ok(());
    }
    let Some(object_id) = text(object, "id") else {
        return Ok(());
    };
    // Autoria é de quem assinou: objeto atribuído a terceiro dentro de
    // Create alheio é personificação, não resposta.
    if let Some(attributed) = object.get("attributedTo").and_then(value_id) {
        if attributed != doc.id {
            return Ok(());
        }
    }
    if doc.id == profile.actor_uri() {
        return Ok(());
    }
    let existing = store
        .reaction_by_external(Protocol::ActivityPub, &object_id)
        .map_err(|error| error.to_string())?;
    let resolved = match object.get("inReplyTo").and_then(value_id) {
        Some(target) => resolve_target(store, &target)?,
        None => None,
    };
    let (entry_id, parent_reaction_id) = match (resolved, &existing) {
        (Some(found), _) => found,
        // Update de objeto já ingerido pode vir sem inReplyTo útil: a
        // entrada é a da reação existente.
        (None, Some(existing)) => (
            existing.entry_id.clone(),
            existing.parent_reaction_id.clone(),
        ),
        // Alvo inexistente: descarte silencioso do ADR-004.
        (None, None) => return Ok(()),
    };
    let content_html = text(object, "content").map(|content| {
        let clean = sanitize_html(&content);
        clean.chars().take(MAX_CONTENT_CHARS).collect::<String>()
    });
    let reaction = UniversalReaction {
        id: existing
            .as_ref()
            .map(|reaction| reaction.id.clone())
            .unwrap_or_else(|| random_id("reacao")),
        entry_id,
        protocol: Protocol::ActivityPub,
        external_id: object_id,
        reaction_type: ReactionType::Reply,
        actor: reaction_actor(doc),
        content_html,
        parent_reaction_id,
        created_at: text(object, "published")
            .or_else(|| text(activity, "published"))
            .unwrap_or_else(|| now.to_string()),
        ingested_at: now.to_string(),
    };
    store
        .upsert_reaction_with_raw(&reaction, Some(&activity.to_string()))
        .map_err(|error| error.to_string())
}

fn simple_reaction(
    store: &SqliteStore,
    _profile: &ApProfile,
    doc: &RemoteActorDoc,
    activity: &Value,
    reaction_type: ReactionType,
    now: &str,
) -> Result<(), String> {
    let Some(object) = activity.get("object") else {
        return Ok(());
    };
    let Some(target) = value_id(object) else {
        return Ok(());
    };
    let Some((entry_id, _)) = resolve_target(store, &target)? else {
        // Like/Announce sobre objeto de outra casa: não é reação nossa.
        return Ok(());
    };
    // external_id é o id da atividade (SPEC-006 §5): é ele que o Undo e
    // o Delete referenciam depois. Sem id na atividade, a chave
    // determinística ator+alvo+tipo mantém a dedup de pé.
    let external_id = text(activity, "id")
        .unwrap_or_else(|| format!("{}#{}#{}", target, reaction_type.as_str(), doc.id));
    let existing = store
        .reaction_by_external(Protocol::ActivityPub, &external_id)
        .map_err(|error| error.to_string())?;
    let reaction = UniversalReaction {
        id: existing
            .as_ref()
            .map(|reaction| reaction.id.clone())
            .unwrap_or_else(|| random_id("reacao")),
        entry_id,
        protocol: Protocol::ActivityPub,
        external_id,
        reaction_type,
        actor: reaction_actor(doc),
        content_html: None,
        parent_reaction_id: None,
        created_at: text(activity, "published").unwrap_or_else(|| now.to_string()),
        ingested_at: now.to_string(),
    };
    store
        .upsert_reaction_with_raw(&reaction, Some(&activity.to_string()))
        .map_err(|error| error.to_string())
}

fn delete(
    store: &SqliteStore,
    doc: &RemoteActorDoc,
    activity: &Value,
    now: &str,
) -> Result<(), String> {
    let Some(object) = activity.get("object") else {
        return Ok(());
    };
    let Some(target) = value_id(object) else {
        return Ok(());
    };
    if target == doc.id {
        // O ator apagou a própria conta: a relação de seguidora acaba.
        store
            .remove_follower(&doc.id)
            .map_err(|error| error.to_string())?;
        return Ok(());
    }
    store
        .delete_reaction_at(Protocol::ActivityPub, &target, now)
        .map_err(|error| error.to_string())?;
    Ok(())
}
