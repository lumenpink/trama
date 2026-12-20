//! Contabilidade do pipeline de sindicação do servidor.
//!
//! Estes tipos **não** fazem parte do modelo universal (Tekó): são
//! estado de processo do Trama (decisão D2 do grill de 2026-12-19).
//! Da sindicação, só o fato público vive na entrada — as URLs onde ela
//! foi sindicada, em [`crate::UniversalEntry::syndicated`], derivadas
//! destes registros na leitura do storage. Tentativas, erros e estado
//! de fila de cada cópia são problema de quem publica, não da entrada.

use serde::{Deserialize, Serialize};

use crate::model::Protocol;

/// Estado de uma sindicação.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SyndicationStatus {
    Pending,
    #[default]
    Published,
    Failed,
    Deleted,
}

impl SyndicationStatus {
    /// Nome canônico, idêntico ao serializado e ao gravado no banco.
    pub fn as_str(&self) -> &'static str {
        match self {
            SyndicationStatus::Pending => "pending",
            SyndicationStatus::Published => "published",
            SyndicationStatus::Failed => "failed",
            SyndicationStatus::Deleted => "deleted",
        }
    }
}

/// Ponteiro para a cópia da entrada num protocolo de borda. É por
/// `(protocol, external_id)` que uma reação externa encontra a entrada de
/// origem (ADR-004).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyndicationRecord {
    pub protocol: Protocol,
    /// Identificador no protocolo: URI AP, `at://`, hex do evento Nostr,
    /// `<feed_url>#<hash>` no twtxt, URL de destino no IndieWeb.
    pub external_id: String,
    /// Identificador secundário quando o protocolo exige dois (CID do
    /// ATProto, hash Yarn do twtxt).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_cid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_url: Option<String>,
    #[serde(default)]
    pub status: SyndicationStatus,
    /// Última sincronização, em RFC 3339.
    pub synced_at: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nomes_canonicos_do_status_batem_com_a_serializacao() {
        for (status, nome) in [
            (SyndicationStatus::Pending, "pending"),
            (SyndicationStatus::Published, "published"),
            (SyndicationStatus::Failed, "failed"),
            (SyndicationStatus::Deleted, "deleted"),
        ] {
            assert_eq!(status.as_str(), nome);
            let json = serde_json::to_string(&status).unwrap();
            assert_eq!(json, format!("\"{nome}\""));
        }
    }
}
