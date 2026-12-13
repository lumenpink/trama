//! Reações normalizadas ([`UniversalReaction`], ADR-001 e ADR-004).
//!
//! Reação ingerida é dado de leitura e exibição local: nunca entra na fila
//! de sindicação e nunca é re-sindicada para outra rede.

use serde::{Deserialize, Serialize};

use crate::model::Protocol;

/// Tipo normalizado de uma interação recebida.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReactionType {
    Like,
    Reply,
    Repost,
    Quote,
    Bookmark,
    /// Menção genérica: linka para a entrada sem declarar tipo (webmention
    /// solto, citação em texto). Não é reply: quem só citou não respondeu.
    Mention,
    /// Resposta a evento (p-rsvp da IndieWeb). O valor yes/no/maybe vai no
    /// conteúdo/metadado da reação, não no tipo.
    Rsvp,
}

impl ReactionType {
    /// Nome canônico, idêntico ao serializado e ao gravado no banco.
    pub fn as_str(&self) -> &'static str {
        match self {
            ReactionType::Like => "like",
            ReactionType::Reply => "reply",
            ReactionType::Repost => "repost",
            ReactionType::Quote => "quote",
            ReactionType::Bookmark => "bookmark",
            ReactionType::Mention => "mention",
            ReactionType::Rsvp => "rsvp",
        }
    }
}

/// Quem reagiu, como o protocolo de origem o apresenta.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ReactionActor {
    /// Identificador nativo e estável no protocolo de origem: URI do actor
    /// no ActivityPub, `did:plc:...` no ATProto, pubkey hex no Nostr, URL do
    /// feed no twtxt. É por ele — não pelo handle em texto, que colide entre
    /// instâncias — que self-echo guard e blocklist devem comparar. Fica
    /// `None` só onde o protocolo não tem identidade estável (webmention
    /// solto, por exemplo), e aí vale o `profile_url`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_url: Option<String>,
}

/// Interação externa já resolvida para uma entrada local e deduplicada por
/// `(protocol, external_id)`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UniversalReaction {
    /// UUID v7 em texto. Num upsert por `(protocol, external_id)` o id
    /// existente é preservado, para `parent_reaction_id` não quebrar.
    pub id: String,
    pub entry_id: String,
    pub protocol: Protocol,
    pub external_id: String,
    pub reaction_type: ReactionType,
    pub actor: ReactionActor,
    /// Conteúdo já sanitizado (allowlist estrita, ADR-004). Nunca guardar
    /// HTML cru de terceiro aqui; o cru, se guardado, é o `raw_payload` do
    /// candidato.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_html: Option<String>,
    /// Reação pai, em thread aninhada. A entrada é herdada da raiz.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_reaction_id: Option<String>,
    /// Criação no protocolo de origem, em RFC 3339.
    pub created_at: String,
    /// Ingestão local, em RFC 3339.
    pub ingested_at: String,
}

/// Candidato a reação, como o adapter entrega ao ingestor central: ainda sem
/// entrada resolvida, sem sanitização e sem dedup. Adapter novo só precisa
/// produzir isto; o resto do pipeline é herdado (ADR-004).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IncomingReactionCandidate {
    pub protocol: Protocol,
    pub external_id: String,
    /// Identificadores do alvo como vieram no evento: URL canônica, URI AP,
    /// `at://`, id/coordenada Nostr, hash twtxt. A resolução tenta cada um.
    pub target_identifiers: Vec<String>,
    /// Identificador externo da reação pai, quando é resposta a outra reação.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_external_id: Option<String>,
    pub reaction_type: ReactionType,
    pub actor: ReactionActor,
    /// HTML ainda não sanitizado. Não exibir sem passar pela allowlist.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_content_html: Option<String>,
    /// Criação no protocolo de origem, em RFC 3339.
    pub created_at: String,
    /// Payload original, para depuração e reprocessamento.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_payload: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ator_carrega_identificador_nativo() {
        let actor = ReactionActor {
            native_id: Some("https://mastodon.exemplo/users/maria".to_string()),
            handle: Some("@maria@mastodon.exemplo".to_string()),
            ..Default::default()
        };
        let json = serde_json::to_string(&actor).unwrap();
        assert!(json.contains("native_id"));
        let volta: ReactionActor = serde_json::from_str(&json).unwrap();
        assert_eq!(volta, actor);
    }
}
