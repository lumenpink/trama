//! O ingestor central do ADR-004: estágios em ordem auditável.
//!
//! 1. **Blocklist** — ator/domínio bloqueado não grava; reação viva
//!    dele é tombstonada na hora (bloqueio posterior limpa o passado).
//! 2. **Resolução de alvo** — URL canônica, sindicação
//!    `(protocol, external_id)`, sindicação por CID, reação pai
//!    (resposta aninhada herda a entrada da raiz). Sem alvo local:
//!    descarte silencioso, sem erro e sem lixo.
//! 3. **Anti-eco** — ator é a própria operadora, ou o candidato é o
//!    nosso conteúdo sindicado voltando por ponte: descarta.
//! 4. **Dedup** — tombstone não ressuscita; viva atualiza preservando
//!    `id` e `parent_reaction_id` (upsert do storage).
//! 5. **Sanitização e gravação** — allowlist compartilhada e teto de
//!    conteúdo antes do upsert, com o payload original guardado.
//!
//! Reação ingerida **nunca** entra na `federation_queue`: nenhum
//! estágio enfileira nada. Saída é ato de entrada local, não de reação.

use trama_adapter_indieweb::sanitize_html;
use trama_core::{CoreError, IncomingReactionCandidate, Protocol, UniversalReaction};
use trama_storage_sqlite::{IngestAuditEntry, SqliteStore};
use url::Url;

use crate::random_id;

/// Teto de caracteres do conteúdo de uma reação ingerida — o mesmo
/// declarado no Webmention (#7) e no inbox AP (#9).
const MAX_CONTENT_CHARS: usize = 10_000;

/// Por que um candidato foi descartado. Cada motivo vira também o
/// `reason` da linha de auditoria.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscardReason {
    /// Ator ou domínio na blocklist.
    Blocked,
    /// Nenhum identificador aponta para conteúdo local.
    TargetNotFound,
    /// A reação é da própria casa, ou é o nosso post voltando.
    SelfEcho,
    /// A reação foi excluída na origem e o tombstone manda.
    Tombstoned,
}

impl DiscardReason {
    pub fn as_str(&self) -> &'static str {
        match self {
            DiscardReason::Blocked => "blocked",
            DiscardReason::TargetNotFound => "target_not_found",
            DiscardReason::SelfEcho => "self_echo",
            DiscardReason::Tombstoned => "tombstone",
        }
    }
}

/// Desfecho de uma ingestão, para quem chamou decidir o que responder
/// na borda (o Webmention traduz para o `Outcome` dele, o inbox AP para
/// o 202 silencioso dele).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IngestOutcome {
    /// Reação nova gravada.
    Stored { reaction_id: String },
    /// Reação que já existia, atualizada sem trocar o `id`.
    Updated { reaction_id: String },
    /// Descartada, com o motivo.
    Discarded(DiscardReason),
}

/// O ingestor. Barato de construir: é só uma referência ao storage.
pub struct ReactionIngestor<'a> {
    store: &'a SqliteStore,
}

impl<'a> ReactionIngestor<'a> {
    pub fn new(store: &'a SqliteStore) -> Self {
        Self { store }
    }

    /// Aplica os cinco estágios ao candidato e registra a decisão no
    /// diário de auditoria (`reaction_ingest_log`).
    pub fn ingest(
        &self,
        candidate: &IncomingReactionCandidate,
        now: &str,
    ) -> Result<IngestOutcome, CoreError> {
        // Estágio 1: blocklist. O `is_blocked` do storage cobre ator
        // exato e domínio do host de cada identificador.
        if self.is_blocked(candidate)? {
            // Bloqueio posterior também limpa: reação viva do ator sai.
            if self
                .store
                .reaction_by_external(candidate.protocol, &candidate.external_id)?
                .is_some()
            {
                self.store
                    .delete_reaction_at(candidate.protocol, &candidate.external_id, now)?;
            }
            return self.discard(candidate, DiscardReason::Blocked, now);
        }

        // Estágio 2: resolução de alvo.
        let Some((entry_id, parent_reaction_id)) = self.resolve_target(candidate)? else {
            return self.discard(candidate, DiscardReason::TargetNotFound, now);
        };

        // Estágio 3: anti-eco.
        if self.is_self_echo(candidate)? {
            return self.discard(candidate, DiscardReason::SelfEcho, now);
        }

        // Estágio 4: dedup — tombstone manda, viva atualiza.
        if self
            .store
            .reaction_tombstone_exists(candidate.protocol, &candidate.external_id)?
        {
            return self.discard(candidate, DiscardReason::Tombstoned, now);
        }
        let existing = self
            .store
            .reaction_by_external(candidate.protocol, &candidate.external_id)?;

        // Estágio 5: sanitização e gravação.
        let content_html = candidate.raw_content_html.as_deref().map(|html| {
            let clean = sanitize_html(html);
            clean.chars().take(MAX_CONTENT_CHARS).collect::<String>()
        });
        let reaction = UniversalReaction {
            id: existing
                .as_ref()
                .map(|reaction| reaction.id.clone())
                .unwrap_or_else(|| random_id("reacao")),
            entry_id,
            protocol: candidate.protocol,
            external_id: candidate.external_id.clone(),
            reaction_type: candidate.reaction_type,
            actor: candidate.actor.clone(),
            content_html,
            parent_reaction_id,
            created_at: candidate.created_at.clone(),
            ingested_at: now.to_string(),
        };
        self.store
            .upsert_reaction_with_raw(&reaction, candidate.raw_payload.as_deref())?;
        let (outcome, audit_outcome) = match &existing {
            Some(existing) => (
                IngestOutcome::Updated {
                    reaction_id: existing.id.clone(),
                },
                "updated",
            ),
            None => (
                IngestOutcome::Stored {
                    reaction_id: reaction.id.clone(),
                },
                "stored",
            ),
        };
        self.audit(candidate, audit_outcome, None, now)?;
        Ok(outcome)
    }

    /// Exclusão vinda da origem (Delete AP, Undo, source de webmention
    /// removida): tombstone pela porta única, auditado quando havia
    /// reação viva. Devolve se havia algo para apagar.
    pub fn tombstone(
        &self,
        protocol: Protocol,
        external_id: &str,
        now: &str,
    ) -> Result<bool, CoreError> {
        let changed = self.store.delete_reaction_at(protocol, external_id, now)?;
        if changed {
            self.store.record_ingest_audit(&IngestAuditEntry {
                protocol,
                external_id: external_id.to_string(),
                outcome: "tombstoned".to_string(),
                reason: Some("deleted_at_origin".to_string()),
                created_at: now.to_string(),
            })?;
        }
        Ok(changed)
    }

    fn is_blocked(&self, candidate: &IncomingReactionCandidate) -> Result<bool, CoreError> {
        let mut identifiers: Vec<&str> = vec![candidate.external_id.as_str()];
        if let Some(native_id) = candidate.actor.native_id.as_deref() {
            identifiers.push(native_id);
        }
        if let Some(profile_url) = candidate.actor.profile_url.as_deref() {
            identifiers.push(profile_url);
        }
        for identifier in identifiers {
            if self.store.is_blocked(identifier)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Resolução reversa do ADR-004: para cada identificador, na ordem
    /// em que o adapter os entregou — URL canônica, sindicação,
    /// sindicação por CID, reação já ingerida (a resposta aninhada
    /// herda a entrada da raiz e ganha a mãe). O `parent_external_id`
    /// explícito é a última tentativa.
    fn resolve_target(
        &self,
        candidate: &IncomingReactionCandidate,
    ) -> Result<Option<(String, Option<String>)>, CoreError> {
        for identifier in &candidate.target_identifiers {
            if let Some(found) = self.resolve_one(candidate.protocol, identifier)? {
                return Ok(Some(found));
            }
        }
        if let Some(parent_external_id) = candidate.parent_external_id.as_deref() {
            if let Some(parent) = self
                .store
                .reaction_by_external(candidate.protocol, parent_external_id)?
            {
                return Ok(Some((parent.entry_id, Some(parent.id))));
            }
        }
        Ok(None)
    }

    fn resolve_one(
        &self,
        protocol: Protocol,
        identifier: &str,
    ) -> Result<Option<(String, Option<String>)>, CoreError> {
        if let Some(entry) = self.store.entry_by_canonical_url(identifier)? {
            return Ok(Some((entry.id, None)));
        }
        if let Some(entry_id) = self.store.resolve_syndication(protocol, identifier)? {
            return Ok(Some((entry_id, None)));
        }
        if let Some(entry_id) = self.store.resolve_syndication_cid(protocol, identifier)? {
            return Ok(Some((entry_id, None)));
        }
        if let Some(parent) = self.store.reaction_by_external(protocol, identifier)? {
            return Ok(Some((parent.entry_id, Some(parent.id))));
        }
        Ok(None)
    }

    /// Anti-eco (ADR-004): a reação é da própria casa quando o ator é a
    /// operadora — pelo identificador nativo, pela URL de perfil igual
    /// ao actor da casa, ou pelo handle da casa servido do próprio
    /// domínio — ou quando o candidato **é** o nosso conteúdo: o
    /// `external_id` resolve como sindicação nossa, ou seja, é o post
    /// da casa voltando por uma ponte, não uma reação de terceiro.
    fn is_self_echo(&self, candidate: &IncomingReactionCandidate) -> Result<bool, CoreError> {
        if self
            .store
            .resolve_syndication(candidate.protocol, &candidate.external_id)?
            .is_some()
        {
            return Ok(true);
        }
        let Some(profile) = self.store.actor_profile()? else {
            return Ok(false);
        };
        let own_actor = profile
            .ap_actor_uri
            .clone()
            .unwrap_or_else(|| format!("{}/ap/actor", profile.base_url.trim_end_matches('/')));
        let native = candidate.actor.native_id.as_deref();
        let profile_url = candidate.actor.profile_url.as_deref();
        if native == Some(own_actor.as_str()) || profile_url == Some(own_actor.as_str()) {
            return Ok(true);
        }
        // Handle da casa vindo do próprio domínio: `@lumen@lumen.pink`
        // ou `lumen@lumen.pink` com URL de perfil na casa.
        let own_host = Url::parse(&profile.base_url)
            .ok()
            .and_then(|url| url.host_str().map(str::to_string));
        if let (Some(own_host), Some(handle)) = (own_host, candidate.actor.handle.as_deref()) {
            let handle = handle.trim_start_matches('@');
            let mut parts = handle.splitn(2, '@');
            let (user, host) = (parts.next().unwrap_or(""), parts.next());
            if user == profile.handle && host == Some(own_host.as_str()) {
                let actor_host = profile_url
                    .and_then(|url| Url::parse(url).ok())
                    .and_then(|url| url.host_str().map(str::to_string))
                    .or_else(|| {
                        native
                            .and_then(|url| Url::parse(url).ok())
                            .and_then(|url| url.host_str().map(str::to_string))
                    });
                if actor_host.as_deref() == Some(own_host.as_str()) {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    fn discard(
        &self,
        candidate: &IncomingReactionCandidate,
        reason: DiscardReason,
        now: &str,
    ) -> Result<IngestOutcome, CoreError> {
        self.audit(candidate, "discarded", Some(reason.as_str()), now)?;
        Ok(IngestOutcome::Discarded(reason))
    }

    fn audit(
        &self,
        candidate: &IncomingReactionCandidate,
        outcome: &str,
        reason: Option<&str>,
        now: &str,
    ) -> Result<(), CoreError> {
        self.store.record_ingest_audit(&IngestAuditEntry {
            protocol: candidate.protocol,
            external_id: candidate.external_id.clone(),
            outcome: outcome.to_string(),
            reason: reason.map(str::to_string),
            created_at: now.to_string(),
        })
    }
}
