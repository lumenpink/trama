//! Servidor web do Trama: a face pública IndieWeb de verdade.
//!
//! Rotas: `GET /` (h-card + stream), `GET /{colecao}/{slug}` (página
//! canônica h-entry com reações), `GET /feed.xml`, `GET /feed.json`,
//! `GET /healthz`, `POST /webmention` (ticket #7, verificação assíncrona
//! na fila) e `GET /webmention/{id}` (estado da verificação). Cliente web
//! da operadora (#11, SPEC-009): rotas `/admin*` com login por senha
//! Argon2id, sessão HMAC, compositor, caixa unificada e saúde da fila —
//! ativas só com o segredo de sessão configurado. ActivityPub de leitura (#8):
//! `GET /.well-known/webfinger`, `GET /ap/actor`, `GET /ap/outbox`,
//! `GET /ap/followers`, `GET /ap/following`, NodeInfo e content
//! negotiation na URL canônica (JSON-LD para o Fediverso, HTML mf2 para
//! navegador). Inbox, seguidoras e entrega são o #9.
//!
//! IndieAuth — descoberta e metadata (ticket #28, SPEC-012): a home
//! anuncia `authorization_endpoint` e `token_endpoint` no `Link`
//! header e nas tags `<link>`, e `GET
//! /.well-known/oauth-authorization-server` serve a metadata
//! RFC 8414. Endpoint de autorização (ticket #29, SPEC-013): `GET`/
//! `POST /auth/authorize` com login reaproveitado do cliente web,
//! consentimento, PKCE S256 obrigatório e `redirect_uri` validado
//! contra o declarado pelo cliente. Token endpoint (ticket #30,
//! SPEC-014): `POST /auth/token` troca o código por access token no
//! mesmo cofre dos tokens de API (origem e cliente marcados,
//! migração 9) — ou só pelo `me`, no fluxo de identidade — e
//! `GET /auth/token` verifica um Bearer para servidores de recurso.
//! Integração (ticket #31, SPEC-015): a conferência de Bearer e de
//! escopo por operação mora na régua compartilhada `api_auth` —
//! autenticação (`401`) e escopo (`403 insufficient_scope`) para
//! token de qualquer origem, no mesmo cofre. Rota de API com
//! operação ainda não existe (post, mídia e reações são do painel);
//! a régua nasce provada por testes e carrega a autenticação da
//! verificação, pronta para a primeira rota de API.
//!
//! Micropub (ticket #40, SPEC-016): a primeira rota de API com
//! operação — `POST /micropub` cria note e article (form-encoded e
//! JSON) atrás da régua com escopo `post:write`, e `GET
//! /micropub?q=config` responde a configuração. A home anuncia
//! `rel="micropub"` no `Link` header e na tag `<link>`. A criação
//! é do miolo compartilhado `compose::create_entry` — o mesmo do
//! compositor do painel, extraído neste ticket: uma porta só muda
//! a tradução do pedido e da resposta, nunca o caminho de criação.
//! Endpoint de mídia (ticket #41, SPEC-017): `POST
//! /micropub/media` recebe o arquivo atrás da régua com escopo
//! `media:upload`, pelo mesmo pipeline da `trama-media` do painel,
//! e o `q=config` anuncia o `media-endpoint` quando a instância
//! tem mídia configurada; `photo` na criação faz a entrada `photo`,
//! com o alt que o validador do core exige.
//! Update, delete/undelete e `q=source` (ticket #42, SPEC-018):
//! o `POST /micropub` despacha por `action` para a gestão do post
//! — editar pelo mesmo `apply_draft` do painel, excluir pelo
//! mesmo caminho do Delete AP + soft delete, restaurar pelo
//! espelho do storage — e o `q=source` devolve a representação de
//! origem do post, atrás de `post:write` como as ações.
//!
//! O servidor lê o banco próprio a cada requisição (perfil, entradas,
//! reações) e traduz com o adapter IndieWeb. Nada aqui deforma o objeto
//! genérico de post: tradução é só de borda, nos dois sentidos.
//!
//! ActivityPub de entrada e entrega (ticket #9): `POST /ap/inbox` e
//! `POST /ap/shared-inbox` com verificação obrigatória de HTTP Signature
//! draft-cavage, cache de atores remotos, idempotência por id da
//! atividade, Follow/Undo/Create/Like/Announce/Delete/Block virando
//! grafo local e `UniversalReaction`; e o worker de entrega assinada
//! sobre a mesma `federation_queue` do Webmention. Assinar é da
//! identidade: sem chave carregada (`TRAMA_SECRETS_DIR`), o inbox
//! verifica (chave pública remota basta) mas nada sai daqui.
//!
//! Mídia local (ticket #12, SPEC-010): `GET /media/{arquivo}` serve os
//! arquivos nomeados por hash do diretório de mídia (content-type do
//! tipo real, cache imutável, sem listagem), e `POST /admin/media/upload`
//! recebe o upload do compositor — o pipeline (tipo detectado do
//! conteúdo, imagem re-encodada sem EXIF, variantes) é da `trama-media`.
//!
//! Layout de tenants (ticket #51, SPEC-020, ADR-007): o módulo
//! `tenant` descobre os domínios de uma raiz (`TRAMA_TENANTS_DIR`)
//! — uma pasta por domínio com `tenant.toml`, `trama.db`, `media/`
//! e `secrets/` — validando todos com fail-fast nomeado na partida,
//! e endereça os componentes de cada um (store, mídia, segredos).
//!
//! Resolução de tenant pelo domínio (ticket #52, SPEC-021): o
//! processo serve todos os tenants do registro de uma vez e um
//! middleware resolve, por requisição, o tenant do `Host` — o
//! estado que cada handler recebe é o daquele domínio (banco,
//! mídia, segredos, perfil), e tudo que deriva de base URL deriva
//! dele. Domínio fora do registro é 404 nomeado, sem tenant
//! padrão; `/healthz` é do processo e não resolve tenant. Sem
//! raiz de tenants, o registro tem um estado só e a resolução o
//! devolve para qualquer `Host` — o comportamento histórico. Os
//! laços de fundo iterando tenants são o #53.

mod activitypub;
mod admin;
mod ap_delivery;
mod ap_inbox;
mod api_auth;
mod backfeed;
mod compose;
mod fetch;
mod indieauth;
mod micropub;
mod moderation;
pub mod tenant;
mod webmention;
mod workers;

pub use admin::AdminState;
pub use api_auth::{
    authenticate_bearer, authorize_api, bearer_token, require_scope, SCOPE_MEDIA_UPLOAD,
    SCOPE_POST_WRITE, SCOPE_REACTIONS_READ,
};

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::extract::{DefaultBodyLimit, Extension, Form, Path, Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::{Html, IntoResponse, Json, Response};
use axum::routing::{get, post};
use axum::Router;
use serde::Deserialize;
use trama_adapter_activitypub::{entry_object, is_publicly_fetchable};
use trama_adapter_indieweb::{
    atom_feed, json_feed, render_entry_page, render_home, JoajuRenderer, OperatorProfile,
};
use trama_storage_sqlite::SqliteStore;

pub use ap_delivery::{
    enqueue_accept, enqueue_entry_delivery, process_ap_due, profile_of as ap_profile_of, ApOutcome,
};
pub use fetch::{DnsResolver, FetchError, FetchResponse, GuardedFetcher, SystemResolver};
pub use trama_reactions::{
    enqueue_reply, route_reply, unified_inbox, DiscardReason, InboxFilter, IngestOutcome,
    ReactionIngestor, ReplyEnqueue, ReplyRoute, UnifiedInbox,
};
pub use webmention::{enqueue_inbound, enqueue_outbound, process_due, Outcome, Reject};
pub use workers::{process_queues_cycle, TenantFailure, TenantPass, TenantQueues};

/// Estado compartilhado: o banco é a fonte da verdade.
#[derive(Clone)]
pub struct AppState {
    pub store: SqliteStore,
    pub fetcher: GuardedFetcher,
    /// Processar a fila em background ao receber webmention. Teste desliga
    /// para dirigir o worker manualmente e ser determinístico.
    pub spawn_worker: bool,
    /// Chave da operadora para assinar a entrega ActivityPub, quando o
    /// diretório de segredos foi configurado. Sem ela, o inbox verifica
    /// normalmente e a entrega espera — anônima ela não sai.
    pub signer: Option<trama_identity::ApSigner>,
    /// Cliente web da operadora (#11): presente só quando há segredo de
    /// sessão carregado. Sem ele, `/admin*` responde 503.
    pub admin: Option<AdminState>,
    /// Mídia local (#12): diretório ao lado do banco onde a
    /// `trama-media` grava. Sem ele, `/media/*` é 404 e o upload do
    /// compositor responde erro — a face pública segue de pé.
    pub media: Option<trama_media::MediaStore>,
}

/// Componentes de um tenant no modo condomínio (SPEC-021): os
/// mesmos campos do `AppState` de um domínio só, endereçados pelo
/// domínio — quem monta é a partida (o `main`, a partir do layout
/// da SPEC-020), quem consome é o registro.
pub struct TenantRuntime {
    /// O domínio do tenant (a chave de resolução).
    pub domain: String,
    /// O banco do tenant.
    pub store: SqliteStore,
    /// A chave de assinatura AP carregada dos segredos do tenant.
    pub signer: Option<trama_identity::ApSigner>,
    /// O painel do tenant (sessão assinada pelos segredos dele).
    pub admin: Option<AdminState>,
    /// A mídia do tenant (a pasta `media/` dele).
    pub media: Option<trama_media::MediaStore>,
}

/// Registro dos tenants servidos pelo processo (SPEC-021): o mapa
/// de domínio → estado daquele tenant, montado uma vez na partida.
/// A resolução por requisição é só consulta — nenhum componente
/// abre por requisição.
///
/// Dois modos, escolhidos na partida e nunca pela requisição:
/// condomínio (um estado por domínio; o `Host` manda e domínio
/// fora do mapa não resolve) e um tenant só (o estado único é
/// devolvido para qualquer `Host` — o comportamento histórico do
/// servidor sem raiz de tenants).
#[derive(Clone)]
pub struct TenantRegistry {
    by_domain: HashMap<String, Arc<AppState>>,
    single: Option<Arc<AppState>>,
}

impl TenantRegistry {
    fn single(state: AppState) -> Self {
        Self {
            by_domain: HashMap::new(),
            single: Some(Arc::new(state)),
        }
    }

    fn condominium(states: Vec<(String, AppState)>) -> Self {
        Self {
            by_domain: states
                .into_iter()
                .map(|(domain, state)| (domain, Arc::new(state)))
                .collect(),
            single: None,
        }
    }

    /// Os domínios atendidos pelo registro (operação/diagnóstico).
    pub fn domains(&self) -> Vec<&str> {
        self.by_domain.keys().map(String::as_str).collect()
    }

    /// Resolve o estado de uma requisição pelo domínio dela.
    /// `None` é só do modo condomínio: domínio fora do mapa.
    fn resolve(&self, host: Option<&str>) -> Option<Arc<AppState>> {
        if let Some(single) = &self.single {
            return Some(single.clone());
        }
        let domain = normalize_host(host?)?;
        self.by_domain.get(&domain).cloned()
    }
}

/// Normaliza o `Host` para a chave do registro: minúsculas, sem a
/// porta e sem ponto final (o domínio do layout já é caixa-baixa,
/// SPEC-020). Host vazio ou só com porta não resolve.
fn normalize_host(host: &str) -> Option<String> {
    let host = host.trim().trim_end_matches('.');
    let host = host.split(':').next().unwrap_or("");
    let host = host.to_lowercase();
    if host.is_empty() {
        None
    } else {
        Some(host)
    }
}

/// Middleware da resolução (SPEC-021): escolhe o tenant pelo
/// `Host` da requisição (sem ele, pela autoridade da URI) e o
/// entrega aos handlers como `Extension<Arc<AppState>>` — o corpo
/// dos handlers é o de sempre, sobre o estado do tenant resolvido.
/// `/healthz` é do processo e passa sem resolver.
async fn resolve_tenant(
    State(registry): State<Arc<TenantRegistry>>,
    mut request: Request,
    next: Next,
) -> Response {
    if request.uri().path() == "/healthz" {
        return next.run(request).await;
    }
    let host = request
        .headers()
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string)
        .or_else(|| request.uri().host().map(str::to_string));
    match registry.resolve(host.as_deref()) {
        Some(state) => {
            request.extensions_mut().insert(state);
            next.run(request).await
        }
        None => tenant_not_found(host.as_deref()),
    }
}

/// 404 nomeado do domínio não atendido: nomeia o domínio pedido e
/// não serve conteúdo de tenant nenhum — é distinguível do 404 de
/// página inexistente de um domínio válido.
fn tenant_not_found(host: Option<&str>) -> Response {
    let domain = host.unwrap_or("(sem Host)");
    (
        StatusCode::NOT_FOUND,
        Html(format!(
            "<!DOCTYPE html><html lang=\"pt-BR\"><body><h1>Domínio não atendido</h1>\
             <p>Esta instância do Trama não atende o domínio <strong>{}</strong>.</p></body></html>",
            admin::esc(domain)
        )),
    )
        .into_response()
}

/// Monta o roteador da face pública, com fetch de produção (anti-SSRF sem
/// exceção) e worker de webmention em background.
pub fn router(store: SqliteStore) -> Router {
    router_with_fetcher(store, GuardedFetcher::new(), true)
}

/// Roteador com fetcher injetado — é por aqui que o teste usa a allowlist
/// do servidor de fixture local, sem tocar no caminho de produção.
pub fn router_with_fetcher(
    store: SqliteStore,
    fetcher: GuardedFetcher,
    spawn_worker: bool,
) -> Router {
    router_full(store, fetcher, spawn_worker, None, None, None)
}

/// Roteador completo, com a chave de assinatura da entrega ActivityPub.
pub fn router_with_signer(
    store: SqliteStore,
    fetcher: GuardedFetcher,
    spawn_worker: bool,
    signer: Option<trama_identity::ApSigner>,
) -> Router {
    router_full(store, fetcher, spawn_worker, signer, None, None)
}

/// Roteador com o cliente web da operadora (#11): sessão HMAC carregada
/// do diretório de segredos. `None` desliga o painel (503 em `/admin*`).
pub fn router_with_admin(
    store: SqliteStore,
    fetcher: GuardedFetcher,
    spawn_worker: bool,
    signer: Option<trama_identity::ApSigner>,
    session: Option<trama_identity::SessionSigner>,
) -> Router {
    router_full(
        store,
        fetcher,
        spawn_worker,
        signer,
        session.map(AdminState::new),
        None,
    )
}

/// Roteador completo com mídia local (#12): `media` é o diretório onde a
/// `trama-media` grava e de onde `/media/{arquivo}` serve.
pub fn router_with_media(
    store: SqliteStore,
    fetcher: GuardedFetcher,
    spawn_worker: bool,
    signer: Option<trama_identity::ApSigner>,
    session: Option<trama_identity::SessionSigner>,
    media: Option<trama_media::MediaStore>,
) -> Router {
    router_full(
        store,
        fetcher,
        spawn_worker,
        signer,
        session.map(AdminState::new),
        media,
    )
}

/// Roteador do condomínio (#52, SPEC-021): um processo serve
/// todos os tenants do registro, resolvendo cada requisição pelo
/// `Host`. Os componentes de cada tenant nascem na partida; aqui
/// eles só viram o estado por domínio do registro.
pub fn router_with_tenants(
    tenants: Vec<TenantRuntime>,
    fetcher: GuardedFetcher,
    spawn_worker: bool,
) -> Router {
    let states = tenants
        .into_iter()
        .map(|runtime| {
            (
                runtime.domain,
                AppState {
                    store: runtime.store,
                    fetcher: fetcher.clone(),
                    spawn_worker,
                    signer: runtime.signer,
                    admin: runtime.admin,
                    media: runtime.media,
                },
            )
        })
        .collect();
    router_from_registry(TenantRegistry::condominium(states))
}

fn router_full(
    store: SqliteStore,
    fetcher: GuardedFetcher,
    spawn_worker: bool,
    signer: Option<trama_identity::ApSigner>,
    admin: Option<AdminState>,
    media: Option<trama_media::MediaStore>,
) -> Router {
    router_from_registry(TenantRegistry::single(AppState {
        store,
        fetcher,
        spawn_worker,
        signer,
        admin,
        media,
    }))
}

/// A tabela de rotas é uma só para os dois modos: quem muda é o
/// registro que o middleware de resolução consulta.
fn router_from_registry(registry: TenantRegistry) -> Router {
    Router::new()
        .route("/", get(home))
        .route(
            "/admin/login",
            get(admin::login_page).post(admin::login_submit),
        )
        .route("/admin/logout", post(admin::logout))
        .route("/admin", get(admin::dashboard))
        .route(
            "/admin/compose",
            get(admin::compose_page).post(admin::compose_submit),
        )
        .route(
            "/admin/entries/{slug}/edit",
            get(admin::edit_page).post(admin::edit_submit),
        )
        .route("/admin/entries/{slug}/delete", post(admin::delete_submit))
        .route("/admin/inbox", get(admin::inbox_general))
        .route("/admin/inbox/{entry_id}", get(admin::inbox_entry))
        .route(
            "/admin/reactions/{reaction_id}/reply",
            post(admin::reaction_reply),
        )
        .route(
            "/admin/reactions/{reaction_id}/delete",
            post(admin::reaction_delete),
        )
        .route(
            "/admin/reactions/{reaction_id}/approve",
            post(admin::reaction_approve),
        )
        .route("/admin/health", get(admin::health_page))
        .route("/admin/queue/{id}/retry", post(admin::queue_retry))
        .route("/admin/moderation", get(moderation::moderation_page))
        .route("/admin/moderation/block", post(moderation::block_submit))
        .route(
            "/admin/moderation/unblock",
            post(moderation::unblock_submit),
        )
        .route(
            "/admin/moderation/silence",
            post(moderation::silence_submit),
        )
        .route(
            "/admin/moderation/unsilence",
            post(moderation::unsilence_submit),
        )
        .route(
            "/admin/moderation/followers/approve",
            post(moderation::follower_approve),
        )
        .route(
            "/admin/moderation/followers/reject",
            post(moderation::follower_reject),
        )
        .route("/admin/media/upload", post(admin::media_upload))
        .route("/media/{file}", get(serve_media))
        .route("/feed.xml", get(feed_atom))
        .route("/feed.json", get(feed_json))
        .route("/healthz", get(healthz))
        .route("/webmention", post(webmention_receive))
        .route("/webmention/{id}", get(webmention_status))
        .route(
            "/.well-known/oauth-authorization-server",
            get(indieauth::oauth_authorization_server_metadata),
        )
        .route(
            trama_adapter_indieweb::AUTHORIZATION_ENDPOINT_PATH,
            get(indieauth::authorize_page).post(indieauth::authorize_submit),
        )
        .route(
            trama_adapter_indieweb::TOKEN_ENDPOINT_PATH,
            get(indieauth::token_verify).post(indieauth::token_exchange),
        )
        .route(
            trama_adapter_indieweb::MICROPUB_ENDPOINT_PATH,
            get(micropub::micropub_query).post(micropub::micropub_post),
        )
        .route(
            trama_adapter_indieweb::MICROPUB_MEDIA_ENDPOINT_PATH,
            // O teto de corpo da rota é o maior teto do pipeline
            // (vídeo) mais a folga do enquadramento multipart:
            // quem recusa por tipo e tamanho, com erro nomeado,
            // é a `trama-media` — um teto HTTP menor cortaria
            // arquivo legal com erro opaco (SPEC-017).
            post(micropub::micropub_media_upload).layer(DefaultBodyLimit::max(
                trama_media::MAX_VIDEO_BYTES + 1024 * 1024,
            )),
        )
        .route("/backfeed", post(backfeed::backfeed_submit))
        .route("/.well-known/webfinger", get(activitypub::webfinger))
        .route(
            "/.well-known/nodeinfo",
            get(activitypub::nodeinfo_wellknown),
        )
        .route("/nodeinfo/2.1", get(activitypub::nodeinfo_document_route))
        .route("/nodeinfo/2.0", get(activitypub::nodeinfo_document_route))
        .route("/ap/actor", get(activitypub::actor))
        .route("/ap/outbox", get(activitypub::outbox))
        .route("/ap/followers", get(activitypub::followers))
        .route("/ap/following", get(activitypub::following))
        .route("/ap/inbox", post(ap_inbox::inbox))
        .route("/ap/shared-inbox", post(ap_inbox::inbox))
        .route("/{collection}/{slug}", get(entry_page))
        .fallback(not_found)
        .layer(axum::middleware::from_fn_with_state(
            Arc::new(registry),
            resolve_tenant,
        ))
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

/// Dispara uma passada do worker da fila em background.
pub fn spawn_queue_worker(store: SqliteStore, fetcher: GuardedFetcher) {
    tokio::spawn(async move {
        let now = trama_storage_sqlite::now_rfc3339();
        process_due(&store, &fetcher, &now, now_unix(), "webmention-worker").await;
    });
}

/// Dispara uma passada do worker de entrega ActivityPub em background.
pub fn spawn_ap_delivery(
    store: SqliteStore,
    fetcher: GuardedFetcher,
    signer: trama_identity::ApSigner,
) {
    tokio::spawn(async move {
        let now = trama_storage_sqlite::now_rfc3339();
        process_ap_due(
            &store,
            &fetcher,
            Some(&signer),
            &now,
            now_unix(),
            "ap-delivery",
        )
        .await;
    });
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

/// Anúncio do endpoint webmention no cabeçalho `Link` (o `<link>` no HTML
/// o adapter já emite; os dois juntos é o que a spec pede).
fn webmention_link_header(profile: &OperatorProfile) -> (header::HeaderName, String) {
    (
        header::LINK,
        format!(
            "<{}/webmention>; rel=\"webmention\"",
            profile.base_url.trim_end_matches('/')
        ),
    )
}

pub(crate) fn unavailable() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Html("<!DOCTYPE html><html lang=\"pt-BR\"><body><h1>Trama ainda não configurado</h1><p>Rode o setup de identidade primeiro.</p></body></html>"),
    )
        .into_response()
}

/// GET /media/{arquivo}: serve mídia local nomeada por hash. O nome
/// passa pela validação estrita da `trama-media` (padrão de hash +
/// extensão conhecida); qualquer outra coisa é o mesmo 404 de sempre,
/// sem listagem de diretório e sem tocar em caminho fora do diretório.
/// O nome é o hash do conteúdo, então o cache é imutável por construção.
async fn serve_media(
    Extension(state): Extension<Arc<AppState>>,
    Path(file): Path<String>,
) -> Response {
    let Some(media) = &state.media else {
        return not_found().await;
    };
    let Some((path, mime)) = media.resolve(&file) else {
        return not_found().await;
    };
    match tokio::fs::read(&path).await {
        Ok(bytes) => (
            [
                (header::CONTENT_TYPE, mime.to_string()),
                (
                    header::CACHE_CONTROL,
                    "public, max-age=31536000, immutable".to_string(),
                ),
                (
                    header::HeaderName::from_static("x-content-type-options"),
                    "nosniff".to_string(),
                ),
            ],
            bytes,
        )
            .into_response(),
        Err(_) => not_found().await,
    }
}

async fn healthz() -> &'static str {
    "ok\n"
}

async fn home(Extension(state): Extension<Arc<AppState>>) -> Response {
    let Some(profile) = operator_profile(&state.store) else {
        return unavailable();
    };
    // Stream generoso; a filtragem por visibilidade é do adapter.
    let entries = state.store.recent_entries(50).unwrap_or_default();
    // Registros de sindicação ao lado de cada entrada: a renderização
    // rotula os links pelo protocolo do registro (SPEC-026).
    let entries: Vec<_> = entries
        .into_iter()
        .map(|entry| {
            let syndications = state.store.syndications_of(&entry.id).unwrap_or_default();
            (entry, syndications)
        })
        .collect();
    // Descoberta IndieAuth (#28): os endpoints de autorização e de
    // token entram como link-values no MESMO Link header do
    // webmention; as tags <link> equivalentes o adapter emite no HTML.
    // Micropub (#40) entra no mesmo header combinado, da mesma fonte.
    let (link_name, webmention_value) = webmention_link_header(&profile);
    let link_header = (
        link_name,
        format!(
            "{webmention_value}, {}, <{}>; rel=\"micropub\"",
            indieauth::discovery_link_values(&profile),
            trama_adapter_indieweb::micropub_url(&profile.base_url)
        ),
    );
    (
        [link_header],
        Html(render_home(&profile, &entries, &JoajuRenderer)),
    )
        .into_response()
}

async fn entry_page(
    Extension(state): Extension<Arc<AppState>>,
    headers: HeaderMap,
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
    // Content negotiation na URL canônica: Fediverso recebe o objeto
    // JSON-LD, navegador recebe a página mf2. Objeto que não é servível
    // sem autenticação (private, federated_only, bookmark, like/repost)
    // responde o mesmo 404 da página, sem vazar existência.
    if activitypub::wants_activitypub(&headers) {
        if !is_publicly_fetchable(&entry) {
            return not_found().await;
        }
        let Some(ap) = activitypub::ap_profile(&state) else {
            return unavailable();
        };
        return match entry_object(&ap, &entry, &JoajuRenderer) {
            Ok(Some(object)) => (
                [
                    (
                        header::CONTENT_TYPE,
                        "application/activity+json; charset=utf-8".to_string(),
                    ),
                    (header::VARY, "Accept".to_string()),
                ],
                Json(object),
            )
                .into_response(),
            _ => not_found().await,
        };
    }
    // Caixa unificada do pipeline (#10): a página consome a mesma
    // consulta que o cliente (#11) vai consumir — só vivas, sem filtro
    // de protocolo, na ordem de conversa. O HTML não muda.
    let reactions = unified_inbox(&state.store, &entry.id, InboxFilter::default())
        .map(|inbox| {
            inbox
                .reactions
                .into_iter()
                .map(|item| item.reaction)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let syndications = state.store.syndications_of(&entry.id).unwrap_or_default();
    match render_entry_page(&profile, &entry, &syndications, &reactions, &JoajuRenderer) {
        Some(html) => ([webmention_link_header(&profile)], Html(html)).into_response(),
        None => not_found().await,
    }
}

async fn feed_atom(Extension(state): Extension<Arc<AppState>>) -> Response {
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

async fn feed_json(Extension(state): Extension<Arc<AppState>>) -> Response {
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

#[derive(Debug, Deserialize)]
struct WebmentionForm {
    source: String,
    target: String,
}

/// POST /webmention: valida, enfileira, responde 202 com a URL de estado.
/// A verificação da source acontece no worker — nunca bloqueando aqui.
async fn webmention_receive(
    Extension(state): Extension<Arc<AppState>>,
    form: Result<Form<WebmentionForm>, axum::extract::rejection::FormRejection>,
) -> Response {
    let form = match form {
        Ok(Form(form)) => form,
        Err(_) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "error": "esperado form-encoded com source e target"
                })),
            )
                .into_response()
        }
    };
    let now = trama_storage_sqlite::now_rfc3339();
    match enqueue_inbound(&state.store, &form.source, &form.target, &now) {
        Ok(id) => {
            if state.spawn_worker {
                spawn_queue_worker(state.store.clone(), state.fetcher.clone());
            }
            let status_url = format!("/webmention/{id}");
            (
                StatusCode::ACCEPTED,
                [(header::LOCATION, status_url.clone())],
                Json(serde_json::json!({
                    "status": "queued",
                    "status_url": status_url,
                })),
            )
                .into_response()
        }
        Err(reject) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": reject.to_string() })),
        )
            .into_response(),
    }
}

/// GET /webmention/{id}: estado da verificação enfileirada.
async fn webmention_status(
    Extension(state): Extension<Arc<AppState>>,
    Path(id): Path<String>,
) -> Response {
    let item = state.store.queue_item(&id).ok().flatten().filter(|item| {
        item.destination.starts_with("webmention-in:")
            || item.destination.starts_with("webmention-out:")
    });
    match item {
        Some(item) => Json(serde_json::json!({
            "status": item.status.as_str(),
            "attempts": item.attempts,
            "last_error": item.last_error,
        }))
        .into_response(),
        None => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "verificação desconhecida" })),
        )
            .into_response(),
    }
}

pub(crate) async fn not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        Html("<!DOCTYPE html><html lang=\"pt-BR\"><body><h1>Não encontrado</h1></body></html>"),
    )
        .into_response()
}
