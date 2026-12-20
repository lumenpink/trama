//! Núcleo de domínio do Trama.
//!
//! O modelo canônico ([`UniversalEntry`] e [`UniversalReaction`]), o
//! [`EntryValidator`] e os erros do domínio ([`CoreError`]) vivem no
//! crate **Tekó** e são re-exportados daqui, com pin exato no manifesto
//! (SPEC-026, #71): os módulos `model`, `reaction`, `validator` e
//! `error` desta crate **são** os do Tekó, e os caminhos de sempre
//! (`trama_core::model::Protocol`, `trama_core::EntryValidator`)
//! continuam valendo. Nesta crate ficam só o que é do servidor: as
//! traits de fronteira ([`ports`]), a contabilidade do pipeline de
//! sindicação ([`SyndicationRecord`] e [`SyndicationStatus`], decisão
//! D2) e a lista concreta de slugs reservados das rotas da casa
//! ([`RESERVED_SLUGS`], decisão D3).
//!
//! Os nomes serializados são `snake_case` e são a forma canônica também
//! para o banco de dados: a coluna `protocol` de `syndications`/`reactions`
//! guarda exatamente [`Protocol::as_str`], e `entry_type` guarda
//! [`EntryType::as_str`]. Não inventar sinônimos no schema (nada de
//! `bluesky` onde o enum diz `at_proto`, nada de `webmention` onde o
//! enum diz `indie_web`).

pub mod ports;
pub mod syndication;

pub use teko::error;
pub use teko::model;
pub use teko::reaction;
pub use teko::validator;

pub use error::CoreError;
pub use model::{
    AudioMeta, Author, EntryMetadata, EntryType, EventMeta, GardenStage, GeoLocation,
    InteractionContext, MediaAttachment, MediaKind, Protocol, ReviewMeta, RsvpStatus,
    UniversalEntry, Visibility,
};
pub use reaction::{IncomingReactionCandidate, ReactionActor, ReactionType, UniversalReaction};
pub use syndication::{SyndicationRecord, SyndicationStatus};
pub use validator::EntryValidator;

/// Segmentos que colidem com rotas do próprio Trama e dos protocolos.
///
/// A lista é do servidor — é a tabela de rotas da casa, não invariante
/// de mensagem — e por isso mora aqui e é **fornecida como parâmetro**
/// ao validador do Tekó (D3, validador burro):
/// `EntryValidator::validate(&entry, RESERVED_SLUGS)`.
pub const RESERVED_SLUGS: &[&str] = &[
    "admin",
    "api",
    "static",
    "assets",
    "media",
    "rss",
    "atom",
    "feed",
    "webmention",
    "micropub",
    "inbox",
    "outbox",
    "actor",
    "followers",
    "following",
    "login",
    "auth",
    "setup",
    "null",
    "undefined",
];
