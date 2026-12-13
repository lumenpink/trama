SPEC-000: Núcleo de Domínio Agnóstico (crates/trama-core)
Status: Especificado
Crate: crates/trama-core
Dependências internas: Nenhuma (raiz do grafo de dependências do workspace)

1. Princípios de Design e Orçamento de Dependências
O trama-core é o único crate estritamente obrigatório em todos os alvos de compilação da arquitetura (trama-server, trama-edge, trama-cli e a família de adaptadores trama-adapter-*). Para assegurar uma compilação determinística e um binário enxuto tanto em ambientes nativos de alta performance (x86_64-unknown-linux-musl e aarch64-unknown-linux-gnu) quanto em ambientes com restrições severas de Sandbox Wasm (wasm32-unknown-unknown em Cloudflare Workers ou Fastly Compute@Edge), a especificação do runtime impõe isolamento completo do SO.
1.1 Dependências Permitidas (Cargo.toml)
Crate
Versão / Features Recomendadas
Finalidade
serde

Serialização e deserialização canônica do domínio.
serde_json

Manipulação e validação de payloads JSON intermediários.
uuid

Geração e manipulação de UUIDs ordenáveis no tempo. Fonte de entropia mapeada para Wasm via getrandom/js apenas quando necessário.
time

Formatação e manipulação determinística de ISO 8601 / RFC 3339 sem syscalls nativas.
pulldown-cmark

Parsing sintático de CommonMark determinístico sem dependências C ou regex de alto custo.
ammonia

Sanitização rigorosa de HTML via allowlist estruturada na conversão de textos de reações e artigos.
url

Parsing de URIs, normalização de domínios e utilitários de inspeção de IP.
thiserror

Hierarquia de erros fortemente tipados da camada de domínio.
async-trait

Abstração de contratos assíncronos compatíveis com targets Wasm e multithread.
1.2 Dependências Estritamente Proibidas
Runtimes Assíncronos Concretos: tokio, async-std, smol.
Frameworks de Borda / Web: axum, actix-web, worker, tower.
I/O Concreto e Armazenamento: sqlx, rusqlite, reqwest, tokio-util.
Criptografia Nativa Não-Portável: openssl, bindings C de ring sem fallback puramente Rust/Wasm.
1.3 Compatibilidade Send vs. Wasm Single-Thread (?Send)
Nos ambientes nativos (trama-server), os futures das traits de borda devem satisfazer a restrição Send + Sync para distribuição eficiente em thread pools do runtime tokio. No entanto, em alvos wasm32-unknown-unknown (como Cloudflare Workers via worker-rs), os tipos da API do V8/JS são nativamente !Send.

Mecanismo de Resolução: O trama-core adota a abordagem de compilação condicional via abstração da trait async_trait:

#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
pub trait CoreAsyncPort {}

Quando a feature send for ativada explicitamente no Cargo.toml, as assinaturas das traits passam a exigir Send e Sync de forma determinística, permitindo interoperabilidade limpa em ambos os ecossistemas sem code duplication.

2. Estruturas de Domínio (src/model.rs e src/reaction.rs)
2.1 Modelo Universal de Entradas (src/model.rs)
t
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
ActivityPub,
IndieWeb,
Nostr,
AtProto,
Twtxt,
Garden,
Local,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryType {
Note,
Article,
Photo,
Audio,
Video,
Reply,
Like,
Repost,
Bookmark,
Review,
Read,
Event,
Rsvp,
Checkin,
Listen,
Watch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Visibility {
Public,
Unlisted,
Private,
FederatedOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RsvpStatus {
Yes,
No,
Maybe,
Interested,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
Image,
Audio,
Video,
Document,
Model3d,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaAttachment {
pub kind: MediaKind,
pub url: String,
pub mime_type: String,
pub alt_text: Option,
pub width: Option,
pub height: Option,
pub duration_secs: Option,
pub sha256: Option,
pub blurhash: Option,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GeoLocation {
pub name: Option,
pub latitude: Option,
pub longitude: Option,
pub locality: Option,
pub region: Option,
pub country_name: Option,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReviewMeta {
pub item_title: String,
pub item_uri: Option,
pub rating: Option,
pub status: Option,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventMeta {
pub start_time: String,
pub end_time: Option,
pub is_online: bool,
pub external_url: Option,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioMeta {
pub artist: Option,
pub album: Option,
pub track_number: Option,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EntryMetadata {
pub review: Option,
pub event: Option,
pub audio: Option,
pub garden_stage: Option,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct InteractionContext {
pub in_reply_to: Vec,
pub like_of: Vec,
pub repost_of: Vec,
pub bookmark_of: Vec,
pub read_of: Vec,
pub listen_of: Vec,
pub watch_of: Vec,
pub rsvp_status: Option,
pub community_group: Option,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyndicationRecord {
pub protocol: Protocol,
pub external_id: String,
pub external_cid: Option,
pub public_url: Option,
pub synced_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UniversalEntry {
pub id: String,
pub slug: String,
pub canonical_url: String,
pub entry_type: EntryType,
pub visibility: Visibility,
pub published_at: String,
pub updated_at: Option,
pub language: String,
pub title: Option,
pub summary: Option,
pub body_markdown: String,
pub tags: Vec,
pub wikilinks: Vec,
pub attachments: Vec,
pub interaction: InteractionContext,
pub location: Option,
pub metadata: EntryMetadata,
pub syndications: Vec,
}

### 2.2 Modelo de Reações e Interações (`src/reaction.rs`)

```rust
use serde::{Deserialize, Serialize};
use super::model::Protocol;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReactionType {
    Like,
    Reply,
    Repost,
    Quote,
    Bookmark,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReactionActor {
    pub name: Option<String>,
    pub handle: Option<String>,
    pub profile_url: Option<String>,
    pub avatar_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UniversalReaction {
    pub id: String,
    pub entry_id: String,
    pub protocol: Protocol,
    pub external_id: String,
    pub reaction_type: ReactionType,
    pub actor: ReactionActor,
    pub content_html: Option<String>,
    pub parent_reaction_id: Option<String>,
    pub created_at: String,
    pub ingested_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IncomingReactionCandidate {
    pub protocol: Protocol,
    pub external_id: String,
    pub target_identifiers: Vec<String>,
    pub parent_external_id: Option<String>,
    pub reaction_type: ReactionType,
    pub actor: ReactionActor,
    pub raw_content_html: Option<String>,
    pub created_at: String,
    pub raw_payload: Option<String>,
}

3. Traits de Fronteira / Interfaces (src/ports.rs)
As interfaces de entrada e saída (ports) definem os limites do domínio puro. Nenhuma referência a SQL, HTTP concreto ou File System pode ser introduzida nestas assinaturas.

use crate::model::*;
use crate::reaction::*;
use crate::error::CoreError;

#[derive(Debug, Clone)]
pub struct HttpRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status_code: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct StoredBlob {
    pub key: String,
    pub content_type: String,
    pub size_bytes: u64,
    pub sha256: String,
}

pub struct BlobStream {
    pub meta: StoredBlob,
    pub payload: Vec<u8>, 
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SigningAlgorithm {
    Ed25519,
    RsaSha256,
    EcdsaSecp256k1,
}

#[derive(Debug, Clone)]
pub struct AdapterContext {
    pub base_canonical_url: String,
    pub agent_identifier: String,
}

// Interfaces Abstratas de Persistência e E/S

#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
pub trait EntryRepository: Send + Sync {
    async fn save(&self, entry: &UniversalEntry) -> Result<(), CoreError>;
    async fn find_by_id(&self, id: &str) -> Result<Option<UniversalEntry>, CoreError>;
    async fn find_by_slug(&self, slug: &str) -> Result<Option<UniversalEntry>, CoreError>;
    async fn find_by_canonical_url(&self, url: &str) -> Result<Option<UniversalEntry>, CoreError>;
    async fn resolve_syndication(&self, protocol: Protocol, external_id: &str) -> Result<Option<String>, CoreError>;
    async fn resolve_syndication_cid(&self, protocol: Protocol, external_cid: &str) -> Result<Option<String>, CoreError>;
    async fn record_syndication(&self, entry_id: &str, record: &SyndicationRecord) -> Result<(), CoreError>;
}

#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
pub trait ReactionRepository: Send + Sync {
    async fn upsert(&self, reaction: &UniversalReaction) -> Result<(), CoreError>;
    async fn delete_by_external(&self, protocol: Protocol, external_id: &str) -> Result<bool, CoreError>;
    async fn find_id_by_external(&self, protocol: Protocol, external_id: &str) -> Result<Option<String>, CoreError>;
    async fn list_for_entry(&self, entry_id: &str) -> Result<Vec<UniversalReaction>, CoreError>;
}

#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
pub trait BlobStore: Send + Sync {
    async fn put(&self, key: &str, content_type: &str, bytes: &[u8]) -> Result<StoredBlob, CoreError>;
    async fn get_range(&self, key: &str, range: Option<(u64, Option<u64>)>) -> Result<BlobStream, CoreError>;
}

#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
pub trait Signer: Send + Sync {
    async fn sign(&self, key_id: &str, algo: SigningAlgorithm, payload: &[u8]) -> Result<Vec<u8>, CoreError>;
    async fn verify(&self, public_key: &[u8], algo: SigningAlgorithm, payload: &[u8], signature: &[u8]) -> Result<bool, CoreError>;
    async fn public_key(&self, key_id: &str) -> Result<Vec<u8>, CoreError>;
}

#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
pub trait OutboundTransport: Send + Sync {
    async fn http_send(&self, req: HttpRequest) -> Result<HttpResponse, CoreError>;
    async fn nostr_query(&self, relay_url: &str, filters_json: &[String], timeout_ms: u64) -> Result<Vec<String>, CoreError>;
    async fn nostr_publish(&self, relay_url: &str, event_json: &str, timeout_ms: u64) -> Result<(), CoreError>;
}

#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
pub trait OutboundAdapter: Send + Sync {
    fn protocol(&self) -> Protocol;
    async fn publish(&self, entry: &UniversalEntry, ctx: &AdapterContext) -> Result<Option<SyndicationRecord>, CoreError>;
    async fn delete(&self, record: &SyndicationRecord, ctx: &AdapterContext) -> Result<(), CoreError>;
}

4. Serviços de Domínio Puros (src/services/)
4.1 Validador de Entradas (src/services/validator.rs)
O EntryValidator impõe a consistência interna das estruturas antes de qualquer tentativa de gravação ou sincronização federada.t
use crate::model::*;
use crate::error::CoreError;

pub struct EntryValidator;

impl EntryValidator {
pub fn validate(entry: &UniversalEntry) -> Result<(), CoreError> {
Self::validate_slug(&entry.slug)?;

    match entry.entry_type {
        EntryType::Article => {
            if entry.title.as_ref().map_or(true, |t| t.trim().is_empty()) {
                return Err(CoreError::ValidationError("Article must have a non-empty title".into()));
            }
        }
        EntryType::Rsvp => {
            if entry.interaction.rsvp_status.is_none() {
                return Err(CoreError::ValidationError("Rsvp entry requires rsvp_status".into()));
            }
            if entry.interaction.in_reply_to.is_empty() {
                return Err(CoreError::ValidationError("Rsvp entry requires at least one in_reply_to URL".into()));
            }
        }
        EntryType::Reply => {
            if entry.interaction.in_reply_to.is_empty() {
                return Err(CoreError::ValidationError("Reply entry requires in_reply_to target".into()));
            }
        }
        EntryType::Like => {
            if entry.interaction.like_of.is_empty() {
                return Err(CoreError::ValidationError("Like entry requires like_of target".into()));
            }
        }
        EntryType::Repost => {
            if entry.interaction.repost_of.is_empty() {
                return Err(CoreError::ValidationError("Repost entry requires repost_of target".into()));
            }
        }
        EntryType::Bookmark => {
            if entry.interaction.bookmark_of.is_empty() {
                return Err(CoreError::ValidationError("Bookmark entry requires bookmark_of target".into()));
            }
        }
        EntryType::Event => {
            if entry.metadata.event.is_none() {
                return Err(CoreError::ValidationError("Event entry requires metadata.event configuration".into()));
            }
        }
        _ => {}
    }
    Ok(())
}

fn validat
e_slug(slug: &str) -> Result<(), CoreError> {
if slug.is_empty() || slug.len() > 128 {
return Err(CoreError::ValidationError("Slug must be between 1 and 128 chars".into()));
}
if !slug.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-') {
return Err(CoreError::ValidationError("Slug must be ASCII kebab-case".into()));
}
let reserved = ["admin", "api", "static", "rss", "feed", "null", "undefined"];
if reserved.contains(&slug) {
return Err(CoreError::ValidationError("Slug uses a reserved segment".into()));
}
Ok(())
}
}

### 4.2 Normalizador de Markdown (`src/services/markdown.rs`)

Executa o parsing determinístico da especificação CommonMark, extração de metadados inline (tags e wikilinks) e sanitização segura.

```rust
use pulldown_cmark::{Parser, Event, Tag, TagEnd};
use ammonia::Builder;
use std::collections::HashSet;

pub struct NormalizedMarkdown {
    pub safe_html: String,
    pub plain_text: String,
    pub extracted_tags: Vec<String>,
    pub extracted_wikilinks: Vec<String>,
}

pub struct MarkdownNormalizer;

impl MarkdownNormalizer {
    pub fn normalize(raw_markdown: &str, private_slugs: &HashSet<String>) -> NormalizedMarkdown {
        let parser = Parser::new(raw_markdown);
        let mut extracted_tags = HashSet::new();
        let mut extracted_wikilinks = HashSet::new();
        let mut plain_text_buf = String::new();
        let mut html_output = String::new();

        for event in parser {
            match &event {
                Event::Text(text) => {
                    plain_text_buf.push_str(text);
                    Self::extract_hashtags(text, &mut extracted_tags);
                    Self::extract_wikilinks(text, &mut extracted_wikilinks);
                }
                _ => {}
            }
        }

        pulldown_cmark::html::push_html(&mut html_output, Parser::new(raw_markdown));

        // Sanitização via allowlist estrita
        let safe_html = Builder::new()
            .add_tags(&["h1", "h2", "h3", "p", "blockquote", "code", "pre", "a", "ul", "ol", "li", "em", "strong"])
            .link_rel(Some("noopener noreferrer target=\"_blank\""))
            .clean(&html_output)
            .to_string();

        // Processamento de Wikilinks com escopo de visibilidade (SPEC-005)
        let processed_wikilinks: Vec<String> = extracted_wikilinks
            .into_iter()
            .map(|slug| {
                if private_slugs.contains(&slug) {
                    format!("[Conteúdo Privado]")
                } else {
                    slug
                }
            })
            .collect();

        NormalizedMarkdown {
            safe_html,
            plain_text: plain_text_buf.trim().to_string(),
            extracted_tags: extracted_tags.into_iter().collect(),
            extracted_wikilinks: processed_wikilinks,
        }
    }

    fn extract_hashtags(text: &str, set: &mut HashSet<String>) {
        for word in text.split_whitespace() {
            if word.starts_with('#') && word.len() > 1 {
                let tag = word.trim_matches(|c: char| !c.is_alphanumeric());
                if !tag.is_empty() {
                    set.insert(tag.to_lowercase());
                }
            }
        }
    }

    fn extract_wikilinks(text: &str, set: &mut HashSet<String>) {
        let mut rest = text;
        while let Some(start) = rest.find("[[") {
            if let Some(end) = rest[start..].find("]]") {
                let content = &rest[start + 2..start + end];
                let slug = content.split('|').next().unwrap_or("").trim();
                if !slug.is_empty() {
                    set.insert(slug.to_string());
                }
                rest = &rest[start + end + 2..];
            } else {
                break;
            }
        }
    }
}
4.3 Proteção Anti-SSRF (src/services/url_guard.rs)
O UrlGuard inspeciona e valida URIs para evitar ataques de Server-Side Request Forgery (SSRF) bloqueando rotas internas e redes privadas antes da execução de operações E/S.

use url::Url;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use crate::error::CoreError;

pub struct UrlGuard;

impl UrlGuard {
    pub fn validate_public_http_url(raw_url: &str) -> Result<Url, CoreError> {
        let parsed = Url::parse(raw_url).map_err(|_| CoreError::UrlGuardError("Invalid URI format".into()))?;

        if parsed.scheme() != "http" && parsed.scheme() != "https" {
            return Err(CoreError::UrlGuardError("Forbidden scheme: only HTTP/HTTPS allowed".into()));
        }

        let host = parsed.host().ok_or_else(|| CoreError::UrlGuardError("Missing host in URL".into()))?;

        match host {
            url::Host::Domain(domain) => {
                if domain.eq_ignore_ascii_case("localhost") 
                    || domain.ends_with(".local") 
                    || domain.ends_with(".internal") {
                    return Err(CoreError::UrlGuardError("Forbidden domain reference".into()));
                }
            }
            url::Host::Ipv4(ip) => Self::validate_ipv4(&ip)?,
            url::Host::Ipv6(ip) => Self::validate_ipv6(&ip)?,
        }

        Ok(parsed)
    }

    fn validate_ipv4(ip: &Ipv4Addr) -> Result<(), CoreError> {
        let octets = ip.octets();
        if ip.is_loopback() // 127.0.0.0/8
            || octets[0] == 10 // RFC 1918 Private
            || (octets[0] == 172 && octets[1] >= 16 && octets[1] <= 31) // RFC 1918 Private
            || (octets[0] == 192 && octets[1] == 168) // RFC 1918 Private
            || (octets[0] == 169 && octets[1] == 254) // Link-local
            || (octets[0] == 100 && octets[1] >= 64 && octets[1] <= 127) // CGNAT
        {
            return Err(CoreError::UrlGuardError("Blocked private/internal IPv4 space".into()));
        }
        Ok(())
    }

    fn validate_ipv6(ip: &Ipv6Addr) -> Result<(), CoreError> {
        if ip.is_loopback() // ::1
            || (ip.segments()[0] & 0xfe00) == 0xfc00 // Unique Local Address (fc00::/7)
            || (ip.segments()[0] & 0xffc0) == 0xfe80 // Link-Local (fe80::/10)
        {
            return Err(CoreError::UrlGuardError("Blocked private/internal IPv6 space".into()));
        }
        Ok(())
    }
}
4.4 Ingestor de Reações (src/services/reaction_ingestor.rs)
Orquestra a pipeline descrita no ADR-004: validação de loops de autor, resolução de alvo de publicação e idempotência de ingestão.

use crate::model::Protocol;
use crate::reaction::*;
use crate::ports::{EntryRepository, ReactionRepository};
use crate::services::url_guard::UrlGuard;
use crate::error::CoreError;
use time::OffsetDateTime;

pub struct SelfEchoGuard {
    pub local_handles: Vec<String>,
    pub local_profile_urls: Vec<String>,
}

impl SelfEchoGuard {
    pub fn is_self_echo(&self, actor: &ReactionActor) -> bool {
        if let Some(ref handle) = actor.handle {
            if self.local_handles.iter().any(|h| h.eq_ignore_ascii_case(handle)) {
                return true;
            }
        }
        if let Some(ref profile) = actor.profile_url {
            if self.local_profile_urls.iter().any(|p| p.eq_ignore_ascii_case(profile)) {
                return true;
            }
        }
        false
    }
}

pub struct ReactionIngestor<'a, E: EntryRepository, R: ReactionRepository> {
    entry_repo: &'a E,
    reaction_repo: &'a R,
    echo_guard: SelfEchoGuard,
}

impl<'a, E: EntryRepository, R: ReactionRepository> ReactionIngestor<'a, E, R> {
    pub fn new(entry_repo: &'a E, reaction_repo: &'a R, echo_guard: SelfEchoGuard) -> Self {
        Self { entry_repo, reaction_repo, echo_guard }
    }

    pub async fn ingest(&self, candidate: IncomingReactionCandidate) -> Result<Option<String>, CoreError> {
        // 1. Verificação de Anti-Loop / Self-Echo
        if self.echo_guard.is_self_echo(&candidate.actor) {
            return Ok(None);
        }

        // 2. Resolução do Alvo da Reação
        let mut resolved_entry_id = None;

        for target in &candidate.target_identifiers {
            if UrlGuard::validate_public_http_url(target).is_ok() {
                if let Some(entry) = self.entry_repo.find_by_canonical_url(target).await? {
                    resolved_entry_id = Some(entry.id);
                    break;
                }
            }
            if let Some(id) = self.entry_repo.resolve_syndication(candidate.protocol, target).await? {
                resolved_entry_id = Some(id);
                break;
            }
            if let Some(id) = self.entry_repo.resolve_syndication_cid(candidate.protocol, target).await? {
                resolved_entry_id = Some(id);
                break;
            }
        }

        let entry_id = match resolved_entry_id {
            Some(id) => id,
            None => return Ok(None), // Reação descartada: alvo não pertence a este nó
        };

        // 3. Sanitização do payload de conteúdo
        let sanitized_content = candidate.raw_content_html.map(|html| {
            ammonia::Builder::new()
                .add_tags(&["p", "a", "em", "strong", "code"])
                .clean(&html)
                .to_string()
        });

        // 4. Resolução da Reação Pai (para threads de resposta aninhadas)
        let parent_reaction_id = match candidate.parent_external_id {
            Some(ref ext_id) => self.reaction_repo.find_id_by_external(candidate.protocol, ext_id).await?,
            None => None,
        };

        let now = OffsetDateTime::now_utc().format(&time::format_description::well_known::Rfc3339)
            .map_err(|_| CoreError::DomainError("Timestamp formatting failed".into()))?;

        // 5. Construção e Persistência Idempotente
        let reaction = UniversalReaction {
            id: uuid::Uuid::now_v7().to_string(),
            entry_id,
            protocol: candidate.protocol,
            external_id: candidate.external_id,
            reaction_type: candidate.reaction_type,
            actor: candidate.actor,
            content_html: sanitized_content,
            parent_reaction_id,
            created_at: candidate.created_at,
            ingested_at: now,
        };

        self.reaction_repo.upsert(&reaction).await?;
        Ok(Some(reaction.id))
    }
}

5. Árvore de Decisão para Extensibilidade do Núcleo
Para manter a estabilidade do trama-core e evitar a poluição do modelo universal, os desenvolvedores e assistentes de código devem seguir as diretrizes estruturais:

                          [Nova Necessidade de Dados/Protocolo]
                                           |
                                  ¿É um dado estritamente?
                                  ¿usado por UM ÚNICO adapter?
                                  /                        \
                             (SIM)                          (NÃO)
                              /                                \
    [NÃO alterar UniversalEntry]                [Campos globais ou transversais]
    - Armazenar no mapa extensível              - Adicionar em UniversalEntry / EntryMetadata.
      SyndicationRecord.external_cid            - Exemplo: suporte a Blurhash ou GeoLocation.
    - Exemplo: rkey (ATProto),                  - Atualizar EntryValidator para manter as
      signature (Nostr).                          invariantes de integridade do domínio.
Regras Complementares de Desenvolvimento
Extensão de Protocolos sem Bloqueios de I/O:
Se uma funcionalidade de federação exigir validação de rede ou resolução remota, o processamento deve ser encapsulado em um OutboundAdapter ou service externo. O trama-core nunca executa I/O diretamente.
Estratégia de Testes Unitários de Domínio:
Testes unitários no trama-core devem rodar com zero dependências externas. Mocks dos repositórios (InMemoryEntryRepo, MockTransport) devem ser instanciados no próprio módulo de testes de trama-core.
Verificação da Compilação Multi-Target:
Antes de submeter alterações no trama-core, execute o processo de validação de compatibilidade:

cargo check --target wasm32-unknown-unknown -p trama-core
cargo test -p trama-core
