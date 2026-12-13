//! Validador de entradas: invariantes internas antes de gravar ou federar.

use crate::error::CoreError;
use crate::model::{EntryType, MediaKind, UniversalEntry};

/// Segmentos que colidem com rotas do próprio Trama e dos protocolos.
const RESERVED_SLUGS: &[&str] = &[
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

/// Impõe a consistência interna de uma [`UniversalEntry`].
///
/// Só os sete tipos da primeira fatia têm invariantes próprias; tipo fora da
/// fatia é recusado com [`CoreError::UnsupportedEntryType`] em vez de ser
/// gravado pela metade, até entrar em uso real (ADR-006).
pub struct EntryValidator;

impl EntryValidator {
    pub fn validate(entry: &UniversalEntry) -> Result<(), CoreError> {
        Self::validate_slug(&entry.slug)?;

        if entry.id.trim().is_empty() {
            return Err(CoreError::InvalidValue {
                field: "id",
                reason: "não pode ser vazio".to_string(),
            });
        }
        if !(entry.canonical_url.starts_with("https://")
            || entry.canonical_url.starts_with("http://"))
        {
            return Err(CoreError::InvalidValue {
                field: "canonical_url",
                reason: "deve ser URL http(s) absoluta".to_string(),
            });
        }
        if entry.published_at.trim().is_empty() {
            return Err(CoreError::InvalidValue {
                field: "published_at",
                reason: "não pode ser vazio".to_string(),
            });
        }
        if let Some(location) = &entry.location {
            if let Some(lat) = location.latitude {
                if !(-90.0..=90.0).contains(&lat) {
                    return Err(CoreError::InvalidValue {
                        field: "location.latitude",
                        reason: "fora do intervalo -90..=90".to_string(),
                    });
                }
            }
            if let Some(lon) = location.longitude {
                if !(-180.0..=180.0).contains(&lon) {
                    return Err(CoreError::InvalidValue {
                        field: "location.longitude",
                        reason: "fora do intervalo -180..=180".to_string(),
                    });
                }
            }
        }

        let has_body = !entry.body_markdown.trim().is_empty();
        let missing = |field: &'static str| CoreError::MissingField {
            entry_type: entry.entry_type,
            field,
        };

        match entry.entry_type {
            EntryType::Note => {
                if !has_body && entry.attachments.is_empty() {
                    return Err(missing("body_markdown"));
                }
            }
            EntryType::Article => {
                if entry.title.as_deref().is_none_or(|t| t.trim().is_empty()) {
                    return Err(missing("title"));
                }
                if !has_body {
                    return Err(missing("body_markdown"));
                }
            }
            EntryType::Photo => {
                let images: Vec<_> = entry
                    .attachments
                    .iter()
                    .filter(|a| a.kind == MediaKind::Image)
                    .collect();
                if images.is_empty() {
                    return Err(missing("attachments"));
                }
                // Foto que federa sem texto alternativo é foto inacessível.
                if images
                    .iter()
                    .any(|a| a.alt_text.as_deref().is_none_or(|t| t.trim().is_empty()))
                {
                    return Err(missing("attachments.alt_text"));
                }
            }
            EntryType::Reply => {
                if entry.interaction.in_reply_to.is_empty() {
                    return Err(missing("interaction.in_reply_to"));
                }
                if !has_body {
                    return Err(missing("body_markdown"));
                }
            }
            EntryType::Like => {
                if entry.interaction.like_of.is_empty() {
                    return Err(missing("interaction.like_of"));
                }
            }
            EntryType::Repost => {
                if entry.interaction.repost_of.is_empty() {
                    return Err(missing("interaction.repost_of"));
                }
            }
            EntryType::Bookmark => {
                if entry.interaction.bookmark_of.is_empty() {
                    return Err(missing("interaction.bookmark_of"));
                }
            }
            other => return Err(CoreError::UnsupportedEntryType(other)),
        }
        Ok(())
    }

    /// Slug ASCII kebab-case, 1 a 128 caracteres, sem hífen nas pontas nem
    /// dobrado, fora da lista de reservados.
    pub fn validate_slug(slug: &str) -> Result<(), CoreError> {
        let invalid = |reason: &str| CoreError::InvalidSlug {
            slug: slug.to_string(),
            reason: reason.to_string(),
        };
        if slug.is_empty() || slug.len() > 128 {
            return Err(invalid("deve ter entre 1 e 128 caracteres"));
        }
        if !slug
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        {
            return Err(invalid("deve ser ASCII kebab-case (a-z, 0-9, hífen)"));
        }
        if slug.starts_with('-') || slug.ends_with('-') || slug.contains("--") {
            return Err(invalid("hífen não pode abrir, fechar nem dobrar"));
        }
        if RESERVED_SLUGS.contains(&slug) {
            return Err(invalid("segmento reservado das rotas do Trama"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{InteractionContext, MediaAttachment, Visibility};

    fn entrada(entry_type: EntryType) -> UniversalEntry {
        UniversalEntry {
            id: "019354a2-7c10-7b20-8f12-3456789abcde".to_string(),
            slug: "primeiro-post".to_string(),
            canonical_url: "https://lumen.pink/notes/primeiro-post".to_string(),
            entry_type,
            visibility: Visibility::Public,
            published_at: "2026-12-13T12:00:00-03:00".to_string(),
            updated_at: None,
            language: "pt-BR".to_string(),
            title: None,
            summary: None,
            body_markdown: "Olá, fediverso.".to_string(),
            tags: vec![],
            wikilinks: vec![],
            attachments: vec![],
            interaction: InteractionContext::default(),
            location: None,
            metadata: Default::default(),
            syndications: vec![],
            extensions: Default::default(),
        }
    }

    fn foto_com_alt() -> MediaAttachment {
        MediaAttachment {
            kind: MediaKind::Image,
            url: "https://lumen.pink/media/abc.jpg".to_string(),
            mime_type: "image/jpeg".to_string(),
            alt_text: Some("Tobias dormindo no sofá".to_string()),
            width: None,
            height: None,
            duration_secs: None,
            sha256: None,
            blurhash: None,
        }
    }

    #[test]
    fn nota_com_corpo_passa_e_sem_corpo_nem_anexo_falha() {
        assert!(EntryValidator::validate(&entrada(EntryType::Note)).is_ok());
        let mut vazia = entrada(EntryType::Note);
        vazia.body_markdown = "   ".to_string();
        assert!(matches!(
            EntryValidator::validate(&vazia),
            Err(CoreError::MissingField {
                field: "body_markdown",
                ..
            })
        ));
        vazia.attachments.push(foto_com_alt());
        assert!(EntryValidator::validate(&vazia).is_ok());
    }

    #[test]
    fn artigo_exige_titulo_e_corpo() {
        let mut artigo = entrada(EntryType::Article);
        assert!(matches!(
            EntryValidator::validate(&artigo),
            Err(CoreError::MissingField { field: "title", .. })
        ));
        artigo.title = Some("Por que um actor só".to_string());
        assert!(EntryValidator::validate(&artigo).is_ok());
        artigo.body_markdown.clear();
        assert!(matches!(
            EntryValidator::validate(&artigo),
            Err(CoreError::MissingField {
                field: "body_markdown",
                ..
            })
        ));
    }

    #[test]
    fn foto_exige_imagem_com_texto_alternativo() {
        let mut foto = entrada(EntryType::Photo);
        foto.body_markdown.clear();
        assert!(matches!(
            EntryValidator::validate(&foto),
            Err(CoreError::MissingField {
                field: "attachments",
                ..
            })
        ));
        let mut sem_alt = foto_com_alt();
        sem_alt.alt_text = None;
        foto.attachments.push(sem_alt);
        assert!(matches!(
            EntryValidator::validate(&foto),
            Err(CoreError::MissingField {
                field: "attachments.alt_text",
                ..
            })
        ));
        foto.attachments[0].alt_text = Some("Tobias dormindo no sofá".to_string());
        assert!(EntryValidator::validate(&foto).is_ok());
    }

    #[test]
    fn interacoes_exigem_alvo() {
        let mut reply = entrada(EntryType::Reply);
        assert!(EntryValidator::validate(&reply).is_err());
        reply
            .interaction
            .in_reply_to
            .push("https://mastodon.exemplo/@maria/123".to_string());
        assert!(EntryValidator::validate(&reply).is_ok());

        let mut like = entrada(EntryType::Like);
        like.body_markdown.clear();
        assert!(EntryValidator::validate(&like).is_err());
        like.interaction
            .like_of
            .push("https://exemplo.org/post".to_string());
        assert!(EntryValidator::validate(&like).is_ok());

        let mut repost = entrada(EntryType::Repost);
        repost.body_markdown.clear();
        assert!(EntryValidator::validate(&repost).is_err());
        repost
            .interaction
            .repost_of
            .push("https://exemplo.org/post".to_string());
        assert!(EntryValidator::validate(&repost).is_ok());

        let mut bookmark = entrada(EntryType::Bookmark);
        bookmark.body_markdown.clear();
        assert!(EntryValidator::validate(&bookmark).is_err());
        bookmark
            .interaction
            .bookmark_of
            .push("https://exemplo.org/artigo".to_string());
        assert!(EntryValidator::validate(&bookmark).is_ok());
    }

    #[test]
    fn tipo_fora_da_fatia_e_recusado() {
        for tipo in [EntryType::Event, EntryType::Review, EntryType::Rsvp] {
            assert!(matches!(
                EntryValidator::validate(&entrada(tipo)),
                Err(CoreError::UnsupportedEntryType(t)) if t == tipo
            ));
        }
    }

    #[test]
    fn slug_regras() {
        for bom in ["a", "primeiro-post", "post-2026-12-13", "abc123"] {
            assert!(EntryValidator::validate_slug(bom).is_ok(), "{bom}");
        }
        for ruim in [
            "",
            "Maiúscula",
            "com_underscore",
            "com espaço",
            "acentuação",
            "-comeca-com-hifen",
            "termina-com-hifen-",
            "hifen--dobrado",
            "admin",
            "webmention",
            "inbox",
        ] {
            assert!(
                matches!(
                    EntryValidator::validate_slug(ruim),
                    Err(CoreError::InvalidSlug { .. })
                ),
                "{ruim}"
            );
        }
        assert!(EntryValidator::validate_slug(&"a".repeat(129)).is_err());
        assert!(EntryValidator::validate_slug(&"a".repeat(128)).is_ok());
    }

    #[test]
    fn url_canonica_e_localizacao_sao_conferidas() {
        let mut e = entrada(EntryType::Note);
        e.canonical_url = "/notes/primeiro-post".to_string();
        assert!(EntryValidator::validate(&e).is_err());

        let mut e = entrada(EntryType::Note);
        e.location = Some(crate::model::GeoLocation {
            latitude: Some(-91.0),
            ..Default::default()
        });
        assert!(matches!(
            EntryValidator::validate(&e),
            Err(CoreError::InvalidValue {
                field: "location.latitude",
                ..
            })
        ));
    }
}
