//! Erros tipados do domínio.

use crate::model::{EntryType, Protocol};

/// Erro do núcleo. As variantes de validação são produzidas pelo
/// [`crate::EntryValidator`]; as demais são a forma comum de as implementações
/// de fronteira (armazenamento, transporte, assinatura, adapters) reportarem
/// falha sem vazar tipos concretos para o domínio.
#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    /// Slug fora das regras (ASCII kebab-case, tamanho, reservados).
    #[error("slug inválido {slug:?}: {reason}")]
    InvalidSlug { slug: String, reason: String },

    /// Campo obrigatório para o tipo da entrada está ausente ou vazio.
    #[error("entrada do tipo {entry_type} exige o campo {field}")]
    MissingField {
        entry_type: EntryType,
        field: &'static str,
    },

    /// Tipo fora da primeira fatia: o enum o conhece, mas ainda não há
    /// comportamento nem validação para ele (ADR-006).
    #[error("tipo de entrada ainda não suportado nesta fatia: {0}")]
    UnsupportedEntryType(EntryType),

    /// Valor presente, mas fora do domínio aceito.
    #[error("valor inválido em {field}: {reason}")]
    InvalidValue { field: &'static str, reason: String },

    /// Recurso procurado não existe.
    #[error("não encontrado: {0}")]
    NotFound(String),

    /// Conflito de unicidade (slug, URL canônica, sindicação duplicada).
    #[error("conflito: {0}")]
    Conflict(String),

    /// Falha da camada de armazenamento.
    #[error("armazenamento: {0}")]
    Storage(String),

    /// Falha de transporte de saída (HTTP e afins).
    #[error("transporte: {0}")]
    Transport(String),

    /// Falha de assinatura ou verificação criptográfica.
    #[error("assinatura: {0}")]
    Signing(String),

    /// Falha de um adapter de protocolo.
    #[error("adapter {protocol}: {message}")]
    Adapter { protocol: Protocol, message: String },
}
