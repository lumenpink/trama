//! Tradução `UniversalEntry` → objeto/atividade ActivityStreams 2.0.
//!
//! IDs estáveis por construção: o objeto é a própria URL canônica (a mesma
//! que a página mf2 serve, com content negotiation), e cada atividade
//! deriva dela com fragmento (`#create`, `#like`, `#update-…`, `#delete`).
//! Editar não troca o id do objeto; apagar vira `Delete` com `Tombstone`.
//! A entrega dessas atividades é o ticket #9; aqui a forma fica pronta.

use serde_json::{json, Map, Value};
use trama_adapter_indieweb::{MarkdownRenderer, RenderError};
use trama_core::{EntryType, MediaKind, UniversalEntry, Visibility};

use crate::{addressing, context, ApProfile};

/// A entrada gera atividade ActivityPub? `private` e `bookmark` não
/// federam (ver decisões no `lib.rs`); tipo fora da fatia também não.
pub fn is_federatable(entry: &UniversalEntry) -> bool {
    entry.visibility != Visibility::Private
        && entry.entry_type.is_first_slice()
        && entry.entry_type != EntryType::Bookmark
}

/// O objeto pode ser servido sem autenticação na URL canônica? Só
/// `public`/`unlisted`: `federated_only` espera fetch assinado (#9) e
/// `private`/`bookmark` não têm objeto AP.
pub fn is_publicly_fetchable(entry: &UniversalEntry) -> bool {
    matches!(entry.visibility, Visibility::Public | Visibility::Unlisted)
        && is_federatable(entry)
        && !matches!(entry.entry_type, EntryType::Like | EntryType::Repost)
}

fn activity_id(entry: &UniversalEntry, kind: &str) -> String {
    format!("{}#{kind}", entry.canonical_url)
}

fn hashtags(profile: &ApProfile, entry: &UniversalEntry) -> Vec<Value> {
    entry
        .tags
        .iter()
        .map(|tag| {
            let clean = tag.trim_start_matches('#');
            json!({
                "type": "Hashtag",
                "href": format!("{}/tags/{}", profile.base(), clean.to_ascii_lowercase()),
                "name": format!("#{clean}"),
            })
        })
        .collect()
}

/// Menções `@handle@dominio` no corpo viram `tag` Mention apontando para o
/// actor remoto na forma convencional `https://dominio/@handle`. É
/// heurística de borda: quem resolve de verdade é o WebFinger da entrega
/// (#9); aqui a forma fica declarada e testada.
fn mentions(entry: &UniversalEntry) -> Vec<Value> {
    let mut found: Vec<Value> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for token in entry
        .body_markdown
        .split(|c: char| c.is_whitespace() || "()[]<>,;\"'".contains(c))
    {
        let token = token.trim_end_matches(['.', '!', '?', ':']);
        let Some(rest) = token.strip_prefix('@') else {
            continue;
        };
        let Some((handle, domain)) = rest.split_once('@') else {
            continue;
        };
        let handle_ok = !handle.is_empty()
            && handle
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c));
        let domain_ok = domain.contains('.')
            && domain
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || ".-".contains(c));
        if !handle_ok || !domain_ok {
            continue;
        }
        let name = format!("@{handle}@{domain}");
        if seen.contains(&name) {
            continue;
        }
        seen.push(name.clone());
        found.push(json!({
            "type": "Mention",
            "href": format!("https://{domain}/@{handle}"),
            "name": name,
        }));
    }
    if let Some(group) = &entry.interaction.community_group {
        found.push(json!({
            "type": "Mention",
            "href": group,
            "name": group,
        }));
    }
    found
}

fn attachments(entry: &UniversalEntry) -> Vec<Value> {
    entry
        .attachments
        .iter()
        .map(|media| {
            let kind = match media.kind {
                MediaKind::Image => "Image",
                MediaKind::Audio => "Audio",
                MediaKind::Video => "Video",
                MediaKind::Document | MediaKind::Model3d => "Document",
            };
            let mut attachment = Map::new();
            attachment.insert("type".into(), json!(kind));
            attachment.insert("mediaType".into(), json!(media.mime_type));
            attachment.insert("url".into(), json!(media.url));
            // Alt-text viaja em `name`: é onde o Fediverso o lê (e o
            // validador do core já exige alt em foto da fatia).
            if let Some(alt) = &media.alt_text {
                attachment.insert("name".into(), json!(alt));
            }
            if let Some(width) = media.width {
                attachment.insert("width".into(), json!(width));
            }
            if let Some(height) = media.height {
                attachment.insert("height".into(), json!(height));
            }
            if let Some(blurhash) = &media.blurhash {
                attachment.insert("blurhash".into(), json!(blurhash));
            }
            Value::Object(attachment)
        })
        .collect()
}

/// Objeto AS2 da entrada (`Note`/`Article`), ou `None` quando não há
/// objeto federável: `private`, `bookmark`, `like`/`repost` (que são
/// atividades puras sobre objeto alheio) e tipos fora da fatia.
pub fn entry_object(
    profile: &ApProfile,
    entry: &UniversalEntry,
    renderer: &dyn MarkdownRenderer,
) -> Result<Option<Value>, RenderError> {
    let object_type = match entry.entry_type {
        EntryType::Note | EntryType::Photo | EntryType::Reply => "Note",
        EntryType::Article => "Article",
        _ => return Ok(None),
    };
    let Some((to, cc)) = addressing(profile, entry) else {
        return Ok(None);
    };

    let html = renderer.render(&entry.body_markdown)?;
    let mut object = Map::new();
    object.insert("@context".into(), context());
    object.insert("id".into(), json!(entry.canonical_url));
    object.insert("type".into(), json!(object_type));
    object.insert("attributedTo".into(), json!(profile.actor_uri()));
    if let Some(title) = &entry.title {
        object.insert("name".into(), json!(title));
    }
    if let Some(summary) = &entry.summary {
        object.insert("summary".into(), json!(summary));
    }
    let sensitive = entry
        .extensions
        .get("sensitive")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    object.insert("sensitive".into(), json!(sensitive));
    object.insert("content".into(), json!(html));
    object.insert("contentMap".into(), json!({ entry.language.clone(): html }));
    // O Markdown íntegro acompanha como `source`: quem recebe pode
    // re-renderizar sem raspar HTML, e o objeto genérico não se perde.
    if !entry.body_markdown.trim().is_empty() {
        object.insert(
            "source".into(),
            json!({
                "content": entry.body_markdown,
                "mediaType": "text/markdown",
            }),
        );
    }
    if let Some(target) = entry.interaction.in_reply_to.first() {
        object.insert("inReplyTo".into(), json!(target));
    }
    object.insert("published".into(), json!(entry.published_at));
    if let Some(updated) = &entry.updated_at {
        object.insert("updated".into(), json!(updated));
    }
    object.insert("url".into(), json!(entry.canonical_url));
    object.insert("to".into(), json!(to));
    object.insert("cc".into(), json!(cc));
    let mut tag = hashtags(profile, entry);
    tag.extend(mentions(entry));
    if !tag.is_empty() {
        object.insert("tag".into(), json!(tag));
    }
    let attachment = attachments(entry);
    if !attachment.is_empty() {
        object.insert("attachment".into(), json!(attachment));
    }
    Ok(Some(Value::Object(object)))
}

/// Atividade de publicação da entrada: `Create` com o objeto embutido,
/// `Like`/`Announce` sobre o alvo. `None` para o que não federa.
pub fn entry_activity(
    profile: &ApProfile,
    entry: &UniversalEntry,
    renderer: &dyn MarkdownRenderer,
) -> Result<Option<Value>, RenderError> {
    if !is_federatable(entry) {
        return Ok(None);
    }
    let Some((to, cc)) = addressing(profile, entry) else {
        return Ok(None);
    };
    let actor = profile.actor_uri();

    let (kind, object) = match entry.entry_type {
        EntryType::Like => {
            let Some(target) = entry.interaction.like_of.first() else {
                return Ok(None);
            };
            ("like", json!(target))
        }
        EntryType::Repost => {
            let Some(target) = entry.interaction.repost_of.first() else {
                return Ok(None);
            };
            ("announce", json!(target))
        }
        _ => match entry_object(profile, entry, renderer)? {
            Some(object) => ("create", object),
            None => return Ok(None),
        },
    };
    let activity_type = match kind {
        "like" => "Like",
        "announce" => "Announce",
        _ => "Create",
    };

    let mut activity = Map::new();
    activity.insert("@context".into(), context());
    activity.insert("id".into(), json!(activity_id(entry, kind)));
    activity.insert("type".into(), json!(activity_type));
    activity.insert("actor".into(), json!(actor));
    activity.insert("published".into(), json!(entry.published_at));
    activity.insert("to".into(), json!(to));
    activity.insert("cc".into(), json!(cc));
    activity.insert("object".into(), object);
    Ok(Some(Value::Object(activity)))
}

/// Atividade `Update` da edição: mesmo id de objeto, id de atividade
/// derivado do `updated_at` para cada edição ser distinguível sem trocar
/// a identidade do post.
pub fn update_activity(
    profile: &ApProfile,
    entry: &UniversalEntry,
    renderer: &dyn MarkdownRenderer,
) -> Result<Option<Value>, RenderError> {
    if !is_federatable(entry) || matches!(entry.entry_type, EntryType::Like | EntryType::Repost) {
        return Ok(None);
    }
    let Some((to, cc)) = addressing(profile, entry) else {
        return Ok(None);
    };
    let Some(object) = entry_object(profile, entry, renderer)? else {
        return Ok(None);
    };
    let stamp: String = entry
        .updated_at
        .as_deref()
        .unwrap_or(&entry.published_at)
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    Ok(Some(json!({
        "@context": context(),
        "id": activity_id(entry, &format!("update-{stamp}")),
        "type": "Update",
        "actor": profile.actor_uri(),
        "published": entry.updated_at.clone().unwrap_or_else(|| entry.published_at.clone()),
        "to": to,
        "cc": cc,
        "object": object,
    })))
}

/// Objeto `Tombstone` que substitui o apagado: id e tipo original, nada
/// de conteúdo. `formerType` só quando o tipo tem objeto AP.
pub fn tombstone_object(entry: &UniversalEntry, deleted_at: &str) -> Value {
    let former = match entry.entry_type {
        EntryType::Article => Some("Article"),
        EntryType::Note | EntryType::Photo | EntryType::Reply => Some("Note"),
        _ => None,
    };
    let mut tombstone = Map::new();
    tombstone.insert("@context".into(), context());
    tombstone.insert("id".into(), json!(entry.canonical_url));
    tombstone.insert("type".into(), json!("Tombstone"));
    if let Some(former) = former {
        tombstone.insert("formerType".into(), json!(former));
    }
    tombstone.insert("deleted".into(), json!(deleted_at));
    Value::Object(tombstone)
}

/// Atividade `Delete` com o `Tombstone` embutido. Para `like`/`repost`
/// apagados, o objeto é o id da atividade original — desfazer a reação é
/// apagar a atividade, não o post alheio.
pub fn delete_activity(
    profile: &ApProfile,
    entry: &UniversalEntry,
    deleted_at: &str,
) -> Option<Value> {
    if !is_federatable(entry) {
        return None;
    }
    let (to, cc) = addressing(profile, entry)?;
    let object = match entry.entry_type {
        EntryType::Like => json!(activity_id(entry, "like")),
        EntryType::Repost => json!(activity_id(entry, "announce")),
        _ => tombstone_object(entry, deleted_at),
    };
    Some(json!({
        "@context": context(),
        "id": activity_id(entry, "delete"),
        "type": "Delete",
        "actor": profile.actor_uri(),
        "published": deleted_at,
        "to": to,
        "cc": cc,
        "object": object,
    }))
}
