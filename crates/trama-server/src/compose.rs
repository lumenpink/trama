//! Miolo de criação de entradas (extraído no ticket #40,
//! SPEC-016): montar a `UniversalEntry`, gerar slug único, montar
//! a URL canônica, validar pelo core, gravar e disparar os efeitos
//! de publicação. Nasceu acoplado ao compositor do painel (#11) e
//! foi extraído quando o Micropub virou a segunda porta de entrada
//! — a regra é uma só: **toda porta cria pelo mesmo caminho**, para
//! painel e API nunca divergirem em validação, persistência ou
//! federação.
//!
//! Quem chama declara um [`EntryDraft`] — tipo, título, corpo,
//! tags, anexos, interação, visibilidade — no vocabulário do core,
//! sem campo de formulário nem de protocolo. A tradução do pedido
//! (form do painel, form/JSON Micropub) é de cada borda.

use rand::rngs::OsRng;
use rand::RngCore;
use trama_adapter_activitypub::{delete_activity, entry_activity, update_activity};
use trama_adapter_indieweb::{entry_collection, JoajuRenderer};
use trama_core::{
    EntryType, EntryValidator, InteractionContext, MediaAttachment, Protocol, SyndicationRecord,
    SyndicationStatus, UniversalEntry, Visibility, RESERVED_SLUGS,
};
use trama_storage_sqlite::SqliteStore;

use crate::{ap_profile_of, enqueue_entry_delivery, enqueue_outbound, AppState};

pub(crate) fn now() -> String {
    trama_storage_sqlite::now_rfc3339()
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn random_hex(prefix: &str) -> String {
    let mut bytes = [0u8; 16];
    OsRng.fill_bytes(&mut bytes);
    format!("{prefix}-{}", hex(&bytes))
}

/// Deriva o slug (endereço canônico) da semente — título ou corpo.
/// Regra da SPEC-009 (#80): só a primeira frase/linha entra (corta no
/// primeiro `.` ou no primeiro enter); a transliteração é por
/// decomposição Unicode (NFD) sem as marcas combinantes, pra letra
/// acentuada virar o correlato ASCII em vez de mutilar a palavra; o
/// restante não-alfanumérico vira `-`, com repetições colapsadas e
/// pontas aparadas. Endereço já publicado nunca muda: a regra vale
/// só pra derivação nova.
pub(crate) fn slugify(text: &str) -> String {
    use unicode_normalization::UnicodeNormalization;

    let seed = text.split(['.', '\n']).next().unwrap_or("");
    let mut slug = String::new();
    let mut last_dash = true;
    for ch in seed
        .nfd()
        .filter(|c| !unicode_normalization::char::is_combining_mark(*c))
        .take(80)
    {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !slug.is_empty() {
            slug.push('-');
            last_dash = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() {
        "post".to_string()
    } else {
        slug
    }
}

pub(crate) fn unique_slug(store: &SqliteStore, base: &str, keep: Option<&str>) -> String {
    let mut candidate = base.to_string();
    let mut suffix = 2;
    loop {
        if Some(candidate.as_str()) == keep {
            return candidate;
        }
        match store.entry_by_slug(&candidate) {
            Ok(Some(_)) => {
                candidate = format!("{base}-{suffix}");
                suffix += 1;
            }
            _ => return candidate,
        }
    }
}

pub(crate) fn mime_guess(url: &str) -> &'static str {
    let lower = url.to_ascii_lowercase();
    if lower.ends_with(".png") {
        "image/png"
    } else if lower.ends_with(".webp") {
        "image/webp"
    } else if lower.ends_with(".gif") {
        "image/gif"
    } else {
        "image/jpeg"
    }
}

pub(crate) fn is_draft(entry: &UniversalEntry) -> bool {
    entry
        .extensions
        .get("draft")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

/// Entrada viva é a que sai de casa: aparece ou federa. Rascunho e
/// privada ficam dentro.
pub(crate) fn is_live(entry: &UniversalEntry) -> bool {
    matches!(
        entry.visibility,
        Visibility::Public
            | Visibility::Unlisted
            | Visibility::FederatedOnly
            | Visibility::Followers
    )
}

/// Anexo cuja URL é mídia local (`.../media/<arquivo>`): troca os
/// metadados chutados pela URL (mime por extensão, sem dimensões nem
/// hash) pelos reais do arquivo gravado, via `trama-media`. O alt é da
/// operadora e fica. URL externa não é tocada.
pub(crate) fn enrich_local_media(state: &AppState, entry: &mut UniversalEntry) {
    let Some(media) = &state.media else {
        return;
    };
    for attachment in &mut entry.attachments {
        let Some((_, file)) = attachment.url.rsplit_once("/media/") else {
            continue;
        };
        if file.contains('/') {
            continue;
        }
        if let Some(stored) = media.describe(file) {
            attachment.mime_type = stored.mime_type.clone();
            attachment.width = stored.width;
            attachment.height = stored.height;
            attachment.sha256 = Some(stored.sha256.clone());
        }
    }
}

/// Efeitos de publicação de uma entrada viva: webmention de saída e
/// entrega ActivityPub (Create ou Update) pelas funções existentes.
/// Rascunho e entrada privada não chamam isto — nada sai.
pub(crate) fn publish_effects(state: &AppState, entry: &UniversalEntry, update: bool) {
    let now = now();
    let _ = enqueue_outbound(&state.store, entry, &now);
    if let Some(profile) = ap_profile_of(&state.store) {
        let activity = if update {
            update_activity(&profile, entry, &JoajuRenderer)
        } else {
            entry_activity(&profile, entry, &JoajuRenderer)
        };
        if let Ok(Some(activity)) = activity {
            let _ = enqueue_entry_delivery(&state.store, entry, &activity, &now);
        }
    }
    if state.spawn_worker {
        crate::spawn_queue_worker(state.store.clone(), state.fetcher.clone());
        if let Some(signer) = &state.signer {
            crate::spawn_ap_delivery(state.store.clone(), state.fetcher.clone(), signer.clone());
        }
    }
}

/// Exclusão suave pelo caminho único (SPEC-018): monta a
/// atividade `Delete` do ActivityPub com a entrada ainda viva,
/// aplica o soft delete do storage e enfileira a entrega. Nasceu
/// inline no painel (#11/#13); o Micropub (#42) é a segunda porta
/// que exclui, e a regra é a de sempre — um caminho só, para
/// painel e API não divergirem nem na federação da exclusão.
/// Devolve se havia entrada viva para excluir.
pub(crate) fn soft_delete_entry(
    state: &AppState,
    entry: &UniversalEntry,
) -> Result<bool, CreateEntryError> {
    let now = now();
    let activity =
        ap_profile_of(&state.store).and_then(|profile| delete_activity(&profile, entry, &now));
    let deleted = state
        .store
        .delete_entry(&entry.id, &now)
        .map_err(|error| CreateEntryError::Storage(error.to_string()))?;
    if let Some(activity) = activity {
        let _ = enqueue_entry_delivery(&state.store, entry, &activity, &now);
        if state.spawn_worker {
            if let Some(signer) = &state.signer {
                crate::spawn_ap_delivery(
                    state.store.clone(),
                    state.fetcher.clone(),
                    signer.clone(),
                );
            }
        }
    }
    Ok(deleted)
}

/// A entrada neutra de uma criação: o que qualquer porta (painel,
/// Micropub, futuras) precisa declarar, já traduzido para os tipos
/// do core. `published_at` é `None` para "agora" — cliente que
/// declara a própria data (Micropub) a preenche.
#[derive(Debug, Clone)]
pub struct EntryDraft {
    pub entry_type: EntryType,
    pub title: Option<String>,
    pub summary: Option<String>,
    pub body_markdown: String,
    pub tags: Vec<String>,
    pub attachments: Vec<MediaAttachment>,
    pub interaction: InteractionContext,
    pub visibility: Visibility,
    /// Rascunho é visibilidade privada com a marca `draft` nas
    /// extensões — o mesmo desenho do painel desde o #11.
    pub draft: bool,
    pub published_at: Option<String>,
    /// As URLs das cópias já publicadas fora daqui, declaradas
    /// por quem cria (a `syndication` do Micropub, #76/SPEC-028).
    /// Fato da autora, não intenção: na criação elas viram
    /// registros `indie_web` pela porta `record_syndication`,
    /// porque a tabela é a única verdade do `syndicated`
    /// (SPEC-026, D2). O painel não declara: lista vazia.
    pub syndicated: Vec<String>,
}

/// Aplica o rascunho sobre uma entrada (nova, na criação; ou a
/// existente, na edição do painel): é a única definição de como os
/// campos declarados viram campos da `UniversalEntry`.
pub(crate) fn apply_draft(entry: &mut UniversalEntry, draft: EntryDraft) {
    entry.entry_type = draft.entry_type;
    entry.title = draft.title;
    entry.summary = draft.summary;
    entry.body_markdown = draft.body_markdown;
    entry.tags = draft.tags;
    entry.interaction = draft.interaction;
    entry.attachments = draft.attachments;
    if draft.draft {
        entry.visibility = Visibility::Private;
        entry
            .extensions
            .insert("draft".to_string(), serde_json::Value::Bool(true));
    } else {
        entry.visibility = draft.visibility;
        entry.extensions.remove("draft");
    }
}

/// Por que uma criação não aconteceu. Quem chama traduz para o seu
/// formato: o painel volta ao formulário (422/500), o Micropub
/// responde o JSON de erro da spec.
#[derive(Debug)]
pub enum CreateEntryError {
    /// A instância ainda não tem perfil de operadora (setup não rodou).
    NotConfigured,
    /// O validador do core recusou; a mensagem é a dele, legível.
    Validation(String),
    /// O banco recusou a gravação; a mensagem é interna e quem
    /// chama decide o quanto dela mostrar.
    Storage(String),
}

impl std::fmt::Display for CreateEntryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CreateEntryError::NotConfigured => write!(f, "instância ainda não configurada"),
            CreateEntryError::Validation(message) => write!(f, "{message}"),
            CreateEntryError::Storage(message) => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for CreateEntryError {}

/// Cria uma entrada pelo caminho único: monta, enriquece mídia
/// local, monta a URL canônica, valida pelo core, grava e — se a
/// entrada é viva — dispara os efeitos de publicação. É o miolo
/// que o compositor do painel sempre executou inline; o Micropub
/// chama esta mesma função.
pub fn create_entry(
    state: &AppState,
    draft: EntryDraft,
) -> Result<UniversalEntry, CreateEntryError> {
    let profile = match state.store.actor_profile() {
        Ok(Some(profile)) => profile,
        Ok(None) => return Err(CreateEntryError::NotConfigured),
        Err(error) => return Err(CreateEntryError::Storage(error.to_string())),
    };
    let base = profile.base_url.trim_end_matches('/');
    let seed = draft
        .title
        .as_deref()
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| draft.body_markdown.trim().to_string());
    let slug = unique_slug(&state.store, &slugify(&seed), None);
    let published_at = draft
        .published_at
        .clone()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(now);
    // As cópias declaradas, sem repetição e na ordem declarada:
    // uma URL declarada duas vezes é uma cópia só (#76).
    let mut declared: Vec<String> = Vec::new();
    for url in &draft.syndicated {
        if !declared.contains(url) {
            declared.push(url.clone());
        }
    }
    let mut entry = UniversalEntry {
        id: random_hex("entrada"),
        slug: slug.clone(),
        canonical_url: String::new(),
        entry_type: EntryType::Note,
        visibility: Visibility::Public,
        published_at,
        updated_at: None,
        language: "pt-BR".to_string(),
        title: None,
        summary: None,
        body_markdown: String::new(),
        tags: Vec::new(),
        wikilinks: Vec::new(),
        attachments: Vec::new(),
        interaction: InteractionContext::default(),
        location: None,
        metadata: Default::default(),
        author: None,
        content_warning: None,
        syndicated: Vec::new(),
        extensions: Default::default(),
    };
    apply_draft(&mut entry, draft);
    // Como a data, o `syndicated` declarado é fixado pela criação
    // fora do `apply_draft` (que é também o caminho da edição):
    // é ele que o validador confere, e são estas URLs que viram
    // registros depois da gravação.
    entry.syndicated = declared;
    enrich_local_media(state, &mut entry);
    entry.canonical_url = format!(
        "{}/{}/{}",
        base,
        entry_collection(entry.entry_type),
        entry.slug
    );
    EntryValidator::validate(&entry, RESERVED_SLUGS)
        .map_err(|error| CreateEntryError::Validation(error.to_string()))?;
    // As cópias declaradas viram registros pela porta combinada —
    // a tabela é a única verdade do `syndicated` (SPEC-026, D2),
    // o payload gravado vai sem ele. Entrada e registros gravam
    // numa transação só: falha de um registro é falha da criação,
    // nomeada, e desfaz a criação inteira — sucesso parcial,
    // nunca (#76; atomicidade no #92, SPEC-033).
    let records: Vec<SyndicationRecord> = entry
        .syndicated
        .iter()
        .map(|url| SyndicationRecord {
            protocol: Protocol::IndieWeb,
            external_id: url.clone(),
            external_cid: None,
            public_url: Some(url.clone()),
            status: SyndicationStatus::Published,
            synced_at: entry.published_at.clone(),
        })
        .collect();
    state
        .store
        .save_entry_with_syndications(&entry, &records)
        .map_err(|error| CreateEntryError::Storage(error.to_string()))?;
    if is_live(&entry) {
        publish_effects(state, &entry, false);
    }
    Ok(entry)
}

#[cfg(test)]
mod tests {
    use super::slugify;

    // #80: o endereço canônico usa só a primeira frase/linha da
    // semente — o corte é no primeiro `.` ou no primeiro enter.
    #[test]
    fn slug_corta_na_primeira_frase() {
        assert_eq!(
            slugify("Eu não resisto a nós dois. Nunca resisti. E nem tento."),
            "eu-nao-resisto-a-nos-dois"
        );
    }

    #[test]
    fn slug_corta_no_primeiro_enter() {
        assert_eq!(
            slugify("Primeira linha do post\nsegunda linha não entra\nnem a terceira"),
            "primeira-linha-do-post"
        );
    }

    // #80: letra acentuada vira o correlato ASCII, nunca separador
    // no meio da palavra.
    #[test]
    fn slug_translitera_acentos_do_portugues() {
        assert_eq!(
            slugify("Post de teste para validação de webmention"),
            "post-de-teste-para-validacao-de-webmention"
        );
        assert_eq!(slugify("Açaí no coração"), "acai-no-coracao");
        assert_eq!(slugify("Pão, lição e ônibus"), "pao-licao-e-onibus");
        assert_eq!(
            slugify("Água, café, ímpar e único"),
            "agua-cafe-impar-e-unico"
        );
        assert_eq!(
            slugify("Âmago, êxito, avô e à vista"),
            "amago-exito-avo-e-a-vista"
        );
    }

    #[test]
    fn slug_casos_de_borda() {
        // Maiúsculas acentuadas transliteram e baixam a caixa.
        assert_eq!(slugify("AÇÃO e Reação"), "acao-e-reacao");
        assert_eq!(slugify("áéí óú"), "aei-ou");
        // Enter de Windows (\r\n) também corta: o \r vira separador
        // e some na ponta.
        assert_eq!(slugify("Um\r\nDois"), "um");
    }

    #[test]
    fn slug_mantem_o_basico() {
        assert_eq!(
            slugify("Tobias dormindo no sofá"),
            "tobias-dormindo-no-sofa"
        );
        assert_eq!(slugify(""), "post");
        assert_eq!(slugify("..."), "post");
    }
}
