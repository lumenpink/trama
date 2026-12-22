//! Caixa unificada de reações (SPEC-008): a consulta única que a
//! página canônica e o cliente (#11) consomem.
//!
//! Lista ordenada em ordem de conversa, contadores por tipo e por
//! protocolo, filtro por protocolo, e o estado de moderação que o
//! storage já conhece — o tombstone — visível quando quem consulta
//! pede. Desde o #13 (SPEC-011), domínio **silenciado** também se
//! aplica aqui: reação viva dele some da caixa sem ter sido apagada.

use trama_core::{CoreError, Protocol, ReactionType, UniversalReaction};
use trama_storage_sqlite::SqliteStore;

/// Filtro da caixa unificada.
#[derive(Debug, Clone, Copy, Default)]
pub struct InboxFilter {
    /// Só reações deste protocolo; `None` é todas as redes juntas —
    /// é essa a caixa unificada.
    pub protocol: Option<Protocol>,
    /// Incluir reações excluídas (tombstone), marcadas na lista.
    pub include_tombstoned: bool,
}

/// Uma reação na caixa, com o estado que o storage conhece dela.
#[derive(Debug, Clone, PartialEq)]
pub struct InboxReaction {
    pub reaction: UniversalReaction,
    /// Excluída na origem ou pela moderação, mantida como tombstone.
    pub tombstoned: bool,
    /// Retida na moderação (SPEC-032): gravada, mas fora da
    /// página pública até a operadora aprovar.
    pub held: bool,
}

/// A caixa de uma entrada: lista + contadores do conjunto filtrado.
/// Contadores contam só reações vivas — tombstone é estado, não voto.
#[derive(Debug, Clone, PartialEq)]
pub struct UnifiedInbox {
    pub reactions: Vec<InboxReaction>,
    pub counts_by_type: Vec<(ReactionType, usize)>,
    pub counts_by_protocol: Vec<(Protocol, usize)>,
    pub total_live: usize,
}

const TYPE_ORDER: [ReactionType; 7] = [
    ReactionType::Like,
    ReactionType::Reply,
    ReactionType::Repost,
    ReactionType::Quote,
    ReactionType::Bookmark,
    ReactionType::Mention,
    ReactionType::Rsvp,
];

const PROTOCOL_ORDER: [Protocol; 7] = [
    Protocol::ActivityPub,
    Protocol::IndieWeb,
    Protocol::Nostr,
    Protocol::AtProto,
    Protocol::Twtxt,
    Protocol::Garden,
    Protocol::Local,
];

/// O ator da reação mora em domínio silenciado? A identidade do ator
/// é o `native_id`; sem ele, a URL de perfil. Erro de leitura do
/// storage não silencia ninguém (falha aberta para a visão: esconder
/// conteúdo por erro de banco seria moderação fantasma).
fn is_silenced(store: &SqliteStore, reaction: &UniversalReaction) -> bool {
    let identifiers = [
        reaction.actor.native_id.as_deref(),
        reaction.actor.profile_url.as_deref(),
    ];
    identifiers
        .into_iter()
        .flatten()
        .any(|id| store.is_actor_domain_silenced(id).unwrap_or(false))
}

/// Consulta a caixa unificada de uma entrada.
pub fn unified_inbox(
    store: &SqliteStore,
    entry_id: &str,
    filter: InboxFilter,
) -> Result<UnifiedInbox, CoreError> {
    let records =
        store.reaction_records_for_entry(entry_id, filter.protocol, filter.include_tombstoned)?;
    let mut reactions = Vec::with_capacity(records.len());
    let mut counts_by_type: Vec<(ReactionType, usize)> =
        TYPE_ORDER.iter().map(|kind| (*kind, 0)).collect();
    let mut counts_by_protocol: Vec<(Protocol, usize)> =
        PROTOCOL_ORDER.iter().map(|kind| (*kind, 0)).collect();
    let mut total_live = 0;
    for record in records {
        let tombstoned = record.is_tombstoned();
        let held = record.is_held();
        // Retenção da moderação (SPEC-032, #77): reação retida
        // some da leitura pública — lista e contadores — sem ter
        // sido apagada; quem pediu `include_tombstoned` pediu a
        // visão da operadora e a vê marcada com `held`, como o
        // tombstone.
        if held && !filter.include_tombstoned {
            continue;
        }
        // Silenciar domínio (SPEC-011, #13): reação **viva** de ator
        // de domínio silenciado some da caixa — lista e contadores —
        // sem ter sido apagada: o registro continua no storage e volta
        // quando o silêncio sai. Tombstone não é escondido por
        // silêncio: ele é estado de moderação, e quem pediu
        // `include_tombstoned` pediu para ver o que a moderação fez.
        if !tombstoned && is_silenced(store, &record.reaction) {
            continue;
        }
        if !tombstoned && !held {
            total_live += 1;
            if let Some(slot) = counts_by_type
                .iter_mut()
                .find(|(kind, _)| *kind == record.reaction.reaction_type)
            {
                slot.1 += 1;
            }
            if let Some(slot) = counts_by_protocol
                .iter_mut()
                .find(|(kind, _)| *kind == record.reaction.protocol)
            {
                slot.1 += 1;
            }
        }
        reactions.push(InboxReaction {
            reaction: record.reaction,
            tombstoned,
            held,
        });
    }
    Ok(UnifiedInbox {
        reactions,
        counts_by_type,
        counts_by_protocol,
        total_live,
    })
}
