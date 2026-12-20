//! Traits de fronteira: os contratos que armazenamento, transporte,
//! assinatura e adapters implementam sem o domínio conhecer I/O concreto.
//!
//! São `async fn` nativos em trait com retorno `impl Future + Send`
//! explícito — o servidor roda em tokio e precisa de futuros `Send`. Sem
//! `async-trait` e sem restrição Wasm, que só existiam pelo edge abandonado
//! (ADR-006). Quem implementa escreve `async fn` normalmente.

use std::future::Future;

use serde::{Deserialize, Serialize};

use crate::error::CoreError;
use crate::model::{Protocol, UniversalEntry};
use crate::reaction::UniversalReaction;
use crate::syndication::SyndicationRecord;

/// Requisição HTTP de saída, já montada pelo adapter.
#[derive(Debug, Clone, PartialEq)]
pub struct HttpRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub timeout_ms: u64,
}

/// Resposta HTTP de saída.
#[derive(Debug, Clone, PartialEq)]
pub struct HttpResponse {
    pub status_code: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// Blob guardado (mídia ao lado do banco na primeira fatia).
#[derive(Debug, Clone, PartialEq)]
pub struct StoredBlob {
    pub key: String,
    pub content_type: String,
    pub size_bytes: u64,
    pub sha256: String,
}

/// Blob lido, com metadados e conteúdo.
#[derive(Debug, Clone, PartialEq)]
pub struct BlobContent {
    pub meta: StoredBlob,
    pub payload: Vec<u8>,
}

/// Algoritmo de assinatura. Schnorr BIP-340 (Nostr) não é ECDSA secp256k1
/// (ES256K do ATProto), e nenhum dos dois é ES256 (P-256): são variantes
/// distintas de propósito, para nenhum adapter assinar com o algoritmo
/// errado achando que é o mesmo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SigningAlgorithm {
    Ed25519,
    /// RSA PKCS#1 v1.5 com SHA-256, o clássico das HTTP Signatures do AP.
    RsaSha256,
    /// Schnorr BIP-340 sobre secp256k1 (Nostr).
    SchnorrSecp256k1,
    /// ECDSA sobre secp256k1, o ES256K do ATProto.
    EcdsaSecp256k1,
    /// ECDSA sobre P-256, o ES256 do ATProto.
    EcdsaP256,
}

/// Contexto que o servidor entrega ao adapter ao publicar.
#[derive(Debug, Clone, PartialEq)]
pub struct AdapterContext {
    /// URL pública base da casa (ex.: `https://lumen.pink`).
    pub base_canonical_url: String,
    /// Identificador do agente para `User-Agent` e afins.
    pub agent_identifier: String,
}

/// Persistência de entradas e resolução reversa de sindicações.
pub trait EntryRepository: Send + Sync {
    fn save(&self, entry: &UniversalEntry) -> impl Future<Output = Result<(), CoreError>> + Send;

    fn find_by_id(
        &self,
        id: &str,
    ) -> impl Future<Output = Result<Option<UniversalEntry>, CoreError>> + Send;

    fn find_by_slug(
        &self,
        slug: &str,
    ) -> impl Future<Output = Result<Option<UniversalEntry>, CoreError>> + Send;

    fn find_by_canonical_url(
        &self,
        url: &str,
    ) -> impl Future<Output = Result<Option<UniversalEntry>, CoreError>> + Send;

    /// Entradas mais recentes primeiro, para a página inicial e os feeds.
    fn list_recent(
        &self,
        limit: u32,
    ) -> impl Future<Output = Result<Vec<UniversalEntry>, CoreError>> + Send;

    /// Resolve `(protocol, external_id)` para o id da entrada local.
    fn resolve_syndication(
        &self,
        protocol: Protocol,
        external_id: &str,
    ) -> impl Future<Output = Result<Option<String>, CoreError>> + Send;

    /// Resolve pelo identificador secundário (CID do ATProto, hash twtxt).
    fn resolve_syndication_cid(
        &self,
        protocol: Protocol,
        external_cid: &str,
    ) -> impl Future<Output = Result<Option<String>, CoreError>> + Send;

    fn record_syndication(
        &self,
        entry_id: &str,
        record: &SyndicationRecord,
    ) -> impl Future<Output = Result<(), CoreError>> + Send;
}

/// Persistência de reações, com dedup por `(protocol, external_id)`.
pub trait ReactionRepository: Send + Sync {
    /// Insere ou atualiza preservando o `id` já existente para o mesmo
    /// `(protocol, external_id)`, para threads não quebrarem em edição.
    fn upsert(
        &self,
        reaction: &UniversalReaction,
    ) -> impl Future<Output = Result<(), CoreError>> + Send;

    /// Apaga e deixa tombstone, para a reação excluída não ressuscitar no
    /// próximo polling. Retorna se havia algo para apagar.
    fn delete_by_external(
        &self,
        protocol: Protocol,
        external_id: &str,
    ) -> impl Future<Output = Result<bool, CoreError>> + Send;

    fn find_by_external(
        &self,
        protocol: Protocol,
        external_id: &str,
    ) -> impl Future<Output = Result<Option<UniversalReaction>, CoreError>> + Send;

    fn list_for_entry(
        &self,
        entry_id: &str,
    ) -> impl Future<Output = Result<Vec<UniversalReaction>, CoreError>> + Send;
}

/// Armazenamento de mídia.
pub trait BlobStore: Send + Sync {
    fn put(
        &self,
        key: &str,
        content_type: &str,
        bytes: &[u8],
    ) -> impl Future<Output = Result<StoredBlob, CoreError>> + Send;

    /// Lê o blob inteiro ou um intervalo `[start, end)` dele, para
    /// `Range` de áudio/vídeo quando esses tipos entrarem.
    fn get_range(
        &self,
        key: &str,
        range: Option<(u64, Option<u64>)>,
    ) -> impl Future<Output = Result<BlobContent, CoreError>> + Send;

    fn delete(&self, key: &str) -> impl Future<Output = Result<bool, CoreError>> + Send;
}

/// Assinatura e verificação, sem prender o domínio a uma biblioteca de cripto.
/// As chaves privadas nunca moram no banco comum (ADR-005); `key_id` é o nome
/// pelo qual a implementação as encontra no seu cofre.
pub trait Signer: Send + Sync {
    fn sign(
        &self,
        key_id: &str,
        algo: SigningAlgorithm,
        payload: &[u8],
    ) -> impl Future<Output = Result<Vec<u8>, CoreError>> + Send;

    fn verify(
        &self,
        public_key: &[u8],
        algo: SigningAlgorithm,
        payload: &[u8],
        signature: &[u8],
    ) -> impl Future<Output = Result<bool, CoreError>> + Send;

    fn public_key(&self, key_id: &str) -> impl Future<Output = Result<Vec<u8>, CoreError>> + Send;
}

/// Transporte de saída injetado nos adapters, para teste determinístico com
/// mock. Só HTTP na primeira fatia; transporte específico de protocolo
/// futuro (WebSocket de relay Nostr, por exemplo) entra como trait própria
/// do adapter, não inchando esta.
pub trait OutboundTransport: Send + Sync {
    fn http_send(
        &self,
        req: HttpRequest,
    ) -> impl Future<Output = Result<HttpResponse, CoreError>> + Send;
}

/// Adapter de saída de um protocolo: traduz a entrada canônica para o formato
/// nativo e devolve o ponteiro de sindicação. Transformação destrutiva
/// (truncar, resumir) é responsabilidade daqui, preservando a entrada
/// integral no banco (ADR-001).
pub trait OutboundAdapter: Send + Sync {
    fn protocol(&self) -> Protocol;

    /// Publica e retorna o registro de sindicação, ou `None` quando o
    /// protocolo não se aplica a esta entrada (ex.: like sem alvo naquele
    /// protocolo), sem isso ser erro.
    fn publish(
        &self,
        entry: &UniversalEntry,
        ctx: &AdapterContext,
    ) -> impl Future<Output = Result<Option<SyndicationRecord>, CoreError>> + Send;

    fn update(
        &self,
        entry: &UniversalEntry,
        record: &SyndicationRecord,
        ctx: &AdapterContext,
    ) -> impl Future<Output = Result<Option<SyndicationRecord>, CoreError>> + Send;

    fn delete(
        &self,
        record: &SyndicationRecord,
        ctx: &AdapterContext,
    ) -> impl Future<Output = Result<(), CoreError>> + Send;
}
