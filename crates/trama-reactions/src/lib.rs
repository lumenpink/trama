//! Pipeline único de ingestão de reações do Trama (ticket #10,
//! ADR-004, SPEC-008).
//!
//! Até o #9, Webmention (#7) e inbox ActivityPub (#9) gravavam
//! `UniversalReaction` cada um pelo seu caminho, repetindo blocklist,
//! resolução de alvo, dedup e tombstone. Esta crate é o caminho único:
//! adapter de qualquer protocolo produz um
//! [`trama_core::IncomingReactionCandidate`] e o [`ReactionIngestor`]
//! aplica os estágios — blocklist, resolução de alvo, anti-eco, dedup
//! com tombstone, sanitização e gravação — com cada decisão registrada
//! no diário de auditoria do storage.
//!
//! Por que uma crate própria, e não o core ou o servidor: o core é
//! domínio puro sem I/O (é o que mantém o objeto de post genérico e
//! indeformável), e o servidor é transporte HTTP — CLI e cliente (#11)
//! também ingerem e consultam. O pipeline fica entre o storage e os
//! adapters, e a dependência aponta sempre para dentro: adapter não
//! conhece o pipeline, só o candidato.
//!
//! A caixa unificada ([`unified_inbox`]) é a consulta única de reações
//! por entrada — lista ordenada, contadores por tipo e por protocolo,
//! filtro por protocolo e tombstone visível quando pedido. O reply
//! routing ([`route_reply`]/[`enqueue_reply`]) garante a regra da
//! Lumen: resposta sai **só** pela rede de origem da reação, nunca
//! cruza rede.
//!
//! Polling/backfill (Nostr, ATProto) está fora desta fatia: sem adapter
//! nem fonte definida. Quando entrar, entra como produtor de candidatos.

mod inbox;
mod ingestor;
mod reply;

pub use inbox::{unified_inbox, InboxFilter, InboxReaction, UnifiedInbox};
pub use ingestor::{DiscardReason, IngestOutcome, ReactionIngestor};
pub use reply::{enqueue_reply, route_reply, ReplyEnqueue, ReplyRoute};

use rand::rngs::OsRng;
use rand::RngCore;

/// Id aleatório com prefixo, no mesmo formato que o servidor já usa
/// (`reacao-…`, `wm-…`, `ap-…`).
pub(crate) fn random_id(prefix: &str) -> String {
    let mut bytes = [0u8; 16];
    OsRng.fill_bytes(&mut bytes);
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("{prefix}-{hex}")
}
