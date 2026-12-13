//! Núcleo de domínio do Trama.
//!
//! Contém o modelo canônico ([`UniversalEntry`] e [`UniversalReaction`]), o
//! [`EntryValidator`] e as traits de fronteira ([`ports`]) que os adapters e o
//! armazenamento implementam. Nenhum I/O concreto mora aqui: sem tokio, sem
//! sqlx/rusqlite, sem cliente HTTP e sem renderização de Markdown — esta última
//! será feita pelo Joaju embutido, em ticket próprio (ADR-006).
//!
//! Os nomes serializados são `snake_case` e são a forma canônica também para o
//! banco de dados: a coluna `protocol` de `syndications`/`reactions` guarda
//! exatamente [`Protocol::as_str`], e `entry_type` guarda
//! [`EntryType::as_str`]. Não inventar sinônimos no schema (nada de `bluesky`
//! onde o enum diz `at_proto`, nada de `webmention` onde o enum diz
//! `indie_web`).

pub mod error;
pub mod model;
pub mod ports;
pub mod reaction;
pub mod validator;

pub use error::CoreError;
pub use model::{
    AudioMeta, EntryMetadata, EntryType, EventMeta, GardenStage, GeoLocation, InteractionContext,
    MediaAttachment, MediaKind, Protocol, ReviewMeta, RsvpStatus, SyndicationRecord,
    SyndicationStatus, UniversalEntry, Visibility,
};
pub use reaction::{IncomingReactionCandidate, ReactionActor, ReactionType, UniversalReaction};
pub use validator::EntryValidator;
