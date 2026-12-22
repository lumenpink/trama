//! Endpoint Micropub (ticket #40, SPEC-016): a primeira rota de
//! API com operação do Trama. Criar note e article por form-encoded
//! e por JSON, atrás da régua `api_auth` (SPEC-015) com escopo
//! `post:write`, e pelo MESMO miolo de criação do compositor do
//! painel (`compose::create_entry`) — mesma validação do core,
//! mesma persistência, mesma fila de sindicação e federação. O
//! Micropub traduz o pedido para o `EntryDraft` e a resposta para
//! o formato da spec; o miolo não sabe que ele existe.
//!
//! Endpoint de mídia e foto (ticket #41, SPEC-017): `POST
//! /micropub/media` recebe o arquivo no campo `file`, atrás da
//! régua com escopo `media:upload`, e grava pelo MESMO pipeline
//! da `trama-media` do upload do painel — devolve `201` com a URL
//! pública da mídia, que a criação referencia no `photo`. Foto
//! no pedido (form ou JSON) faz a entrada ser `photo`, com o alt
//! por imagem que o validador do core exige. E o `q=config` só
//! anuncia o `media-endpoint` quando a instância tem mídia
//! configurada: anunciar endpoint que responde 503 mentiria.
//!
//! Update, delete/undelete e `q=source` (ticket #42, SPEC-018):
//! o `POST /micropub` despacha por `action` — sem `action` é
//! criação; com, é gestão do post identificado pela URL
//! canônica. Editar cai no mesmo `apply_draft` da edição do
//! painel, excluir no mesmo caminho do Delete AP + soft delete
//! (`compose::soft_delete_entry`), restaurar no espelho do
//! storage (`restore_entry`). O `q=source` devolve a
//! representação de origem do post vivo, atrás de `post:write`.
//!
//! Reações próprias (ticket #43, SPEC-019): as propriedades
//! `in-reply-to`, `like-of`, `repost-of` e `bookmark-of` viram
//! o `InteractionContext` do rascunho e mandam no tipo da
//! entrada — reply, like, repost e bookmark nascem pelo mesmo
//! `create_entry`, com a validação e os efeitos do painel
//! (webmention de saída para os alvos; Create/Like/Announce
//! AP; bookmark sem federação, como o adapter já decide).

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Extension, Multipart, Query};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use serde::Deserialize;
use trama_core::{
    EntryType, EntryValidator, InteractionContext, MediaAttachment, MediaKind, Protocol,
    SyndicationRecord, SyndicationStatus, UniversalEntry, Visibility, RESERVED_SLUGS,
};
use trama_media::MediaError;

use crate::api_auth::{
    authenticate_bearer, authorize_api, require_scope, SCOPE_MEDIA_UPLOAD, SCOPE_POST_WRITE,
};
use crate::compose::{
    apply_draft, create_entry, enrich_local_media, is_draft, is_live, mime_guess, now,
    publish_effects, soft_delete_entry, CreateEntryError, EntryDraft,
};
use crate::AppState;

/// Erro no formato Micropub/OAuth: `error` nomeado e
/// `error_description` sóbria, sem detalhe interno.
fn micropub_error(status: StatusCode, error: &str, description: &str) -> Response {
    (
        status,
        Json(serde_json::json!({
            "error": error,
            "error_description": description,
        })),
    )
        .into_response()
}

fn invalid_request(description: &str) -> Response {
    micropub_error(StatusCode::BAD_REQUEST, "invalid_request", description)
}

/// Visibilidade no vocabulário do painel e do core. Valor fora do
/// vocabulário é erro nomeado — diferente do formulário do painel
/// (onde o valor nasce de um `<select>` fechado), aqui quem chama
/// é um cliente qualquer, e ignorar um `visibility` mal digitado
/// publicaria o que era para ser privado.
fn parse_visibility(value: &str) -> Result<Visibility, String> {
    match value {
        "public" => Ok(Visibility::Public),
        "unlisted" => Ok(Visibility::Unlisted),
        "followers" => Ok(Visibility::Followers),
        "federated_only" => Ok(Visibility::FederatedOnly),
        "private" => Ok(Visibility::Private),
        other => Err(format!("visibility desconhecida: {other}")),
    }
}

/// Uma foto declarada no pedido: a URL (em geral a que o media
/// endpoint devolveu) e o texto alternativo, quando declarado.
/// O alt não é conferido aqui: quem barra foto sem alt é o
/// validador do core, na criação compartilhada.
struct PhotoInput {
    url: String,
    alt: Option<String>,
}

impl PhotoInput {
    /// O anexo do rascunho, montado como o painel monta o dele:
    /// URL, mime chutado pela extensão e o alt declarado (aparado;
    /// vazio vira `None`). Os metadados reais de mídia local são
    /// enriquecidos depois, no `create_entry`, pelo caminho que
    /// já existe.
    fn into_attachment(self) -> MediaAttachment {
        MediaAttachment {
            kind: MediaKind::Image,
            mime_type: mime_guess(&self.url).to_string(),
            url: self.url,
            alt_text: self
                .alt
                .map(|alt| alt.trim().to_string())
                .filter(|alt| !alt.is_empty()),
            width: None,
            height: None,
            duration_secs: None,
            sha256: None,
            blurhash: None,
        }
    }
}

/// A família de interação declarada por uma propriedade
/// Micropub (#43): cada uma escolhe um tipo de entrada e um
/// campo do `InteractionContext`, como o tipo escolhido no
/// compositor do painel manda o alvo para o campo certo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InteractionFamily {
    Reply,
    Like,
    Repost,
    Bookmark,
}

/// As propriedades de interação do pedido: as famílias
/// declaradas (a presença conta mesmo com valor vazio — é ela
/// que faz um `like-of=` vazio ser um like sem alvo para o
/// validador recusar, e não uma nota comum) e os alvos de cada
/// uma, na ordem do pedido.
#[derive(Default)]
struct InteractionInput {
    families: Vec<InteractionFamily>,
    reply_to: Vec<String>,
    like_of: Vec<String>,
    repost_of: Vec<String>,
    bookmark_of: Vec<String>,
}

impl InteractionInput {
    fn declare(&mut self, family: InteractionFamily, value: String) {
        if !self.families.contains(&family) {
            self.families.push(family);
        }
        match family {
            InteractionFamily::Reply => self.reply_to.push(value),
            InteractionFamily::Like => self.like_of.push(value),
            InteractionFamily::Repost => self.repost_of.push(value),
            InteractionFamily::Bookmark => self.bookmark_of.push(value),
        }
    }

    /// O tipo e o contexto que o pedido declara. Sem interação,
    /// valem as convenções de sempre (foto pelo anexo, article
    /// pelo `name`, note senão). Com uma família, **ela** manda
    /// no tipo — reply com `name` continua reply, like com
    /// `content` continua like — e os alvos vão limpos (aparados,
    /// sem vazios) para o campo dela; família declarada sem
    /// nenhum alvo utilizável mantém a lista vazia, e quem
    /// recusa é o validador do core. Duas famílias no mesmo
    /// pedido são conflito nomeado: uma entrada tem um tipo só,
    /// e escolher uma em silêncio descartaria a outra reação.
    fn into_draft(
        self,
        has_attachments: bool,
        has_title: bool,
    ) -> Result<(EntryType, InteractionContext), String> {
        fn clean(targets: Vec<String>) -> Vec<String> {
            targets
                .into_iter()
                .map(|target| target.trim().to_string())
                .filter(|target| !target.is_empty())
                .collect()
        }
        match self.families.len() {
            0 => {
                let entry_type = if has_attachments {
                    EntryType::Photo
                } else if has_title {
                    EntryType::Article
                } else {
                    EntryType::Note
                };
                Ok((entry_type, InteractionContext::default()))
            }
            1 => {
                let mut interaction = InteractionContext::default();
                let entry_type = match self.families[0] {
                    InteractionFamily::Reply => {
                        interaction.in_reply_to = clean(self.reply_to);
                        EntryType::Reply
                    }
                    InteractionFamily::Like => {
                        interaction.like_of = clean(self.like_of);
                        EntryType::Like
                    }
                    InteractionFamily::Repost => {
                        interaction.repost_of = clean(self.repost_of);
                        EntryType::Repost
                    }
                    InteractionFamily::Bookmark => {
                        interaction.bookmark_of = clean(self.bookmark_of);
                        EntryType::Bookmark
                    }
                };
                Ok((entry_type, interaction))
            }
            _ => Err("mais de uma propriedade de interação no mesmo pedido \
                 (in-reply-to, like-of, repost-of, bookmark-of): \
                 declare uma reação por vez"
                .to_string()),
        }
    }
}

/// Rascunho a partir dos campos já extraídos do pedido, qualquer
/// que seja o formato de entrada: `name` não vazio faz article,
/// sem `name` é note — a convenção da própria spec Micropub. Foto
/// declarada faz `photo`: é ela quem define o tipo, como o `name`
/// define o article. Propriedade de interação (#43) passa por
/// cima das duas: é ela quem define o tipo.
#[derive(Default)]
struct MicropubFields {
    name: Option<String>,
    content: Option<String>,
    summary: Option<String>,
    categories: Vec<String>,
    published: Option<String>,
    visibility: Option<String>,
    photos: Vec<PhotoInput>,
    syndication: Vec<String>,
    interaction: InteractionInput,
}

fn fields_to_draft(fields: MicropubFields) -> Result<EntryDraft, String> {
    let title = fields
        .name
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty());
    let attachments: Vec<MediaAttachment> = fields
        .photos
        .into_iter()
        .filter(|photo| !photo.url.trim().is_empty())
        .map(PhotoInput::into_attachment)
        .collect();
    let (entry_type, interaction) = fields
        .interaction
        .into_draft(!attachments.is_empty(), title.is_some())?;
    let visibility = match fields.visibility.as_deref().map(str::trim) {
        Some(value) if !value.is_empty() => parse_visibility(value)?,
        _ => Visibility::Public,
    };
    Ok(EntryDraft {
        entry_type,
        title,
        summary: fields
            .summary
            .map(|summary| summary.trim().to_string())
            .filter(|summary| !summary.is_empty()),
        body_markdown: fields.content.unwrap_or_default(),
        tags: fields
            .categories
            .into_iter()
            .map(|tag| tag.trim().to_string())
            .filter(|tag| !tag.is_empty())
            .collect(),
        attachments,
        interaction,
        visibility,
        draft: false,
        published_at: fields
            .published
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty()),
        // As cópias declaradas, limpas como as categorias. Valor
        // presente mas inválido (sem esquema, p.ex.) NÃO é
        // filtrado aqui: quem o recusa, com erro nomeado, é o
        // validador do core sobre o `syndicated` da entrada
        // (#76, SPEC-028) — descartar em silêncio, nunca.
        syndicated: fields
            .syndication
            .into_iter()
            .map(|url| url.trim().to_string())
            .filter(|url| !url.is_empty())
            .collect(),
    })
}

/// Os pares de um corpo form-encoded, na ordem do pedido. O
/// parsing é por pares porque a spec usa chaves repetidas e com
/// colchetes, que o `Form` do axum não coleta em lista.
fn form_pairs(body: &[u8]) -> Vec<(String, String)> {
    url::form_urlencoded::parse(body)
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect()
}

/// Form-encoded: `h=entry`, `name`, `content`, `category[]`
/// repetido (e `category` repetido, que clientes simples também
/// mandam), `published`, `visibility`, `photo`/`photo[]` com a
/// URL de cada foto e `photo_alt` com o alt de cada uma, na mesma
/// ordem. As propriedades de interação (#43) são os campos
/// `in-reply-to`, `like-of`, `repost-of` e `bookmark-of`,
/// repetíveis para vários alvos da mesma família.
fn draft_from_form(pairs: &[(String, String)]) -> Result<EntryDraft, String> {
    let mut fields = MicropubFields::default();
    let mut h: Option<String> = None;
    let mut photo_urls: Vec<String> = Vec::new();
    let mut photo_alts: Vec<String> = Vec::new();
    for (key, value) in pairs {
        let value = value.clone();
        match key.as_ref() {
            "h" => h = Some(value),
            "name" => fields.name = Some(value),
            "content" => fields.content = Some(value),
            "summary" => fields.summary = Some(value),
            "category[]" | "category" => fields.categories.push(value),
            "published" => fields.published = Some(value),
            "visibility" => fields.visibility = Some(value),
            "photo[]" | "photo" => photo_urls.push(value),
            "photo_alt" => photo_alts.push(value),
            "syndication[]" | "syndication" => fields.syndication.push(value),
            "in-reply-to" | "in-reply-to[]" => {
                fields.interaction.declare(InteractionFamily::Reply, value)
            }
            "like-of" | "like-of[]" => fields.interaction.declare(InteractionFamily::Like, value),
            "repost-of" | "repost-of[]" => {
                fields.interaction.declare(InteractionFamily::Repost, value)
            }
            "bookmark-of" | "bookmark-of[]" => fields
                .interaction
                .declare(InteractionFamily::Bookmark, value),
            // `access_token` no corpo é a alternativa da spec ao
            // header; a régua da casa é header-only (SPEC-015) e o
            // campo é ignorado como qualquer outro desconhecido.
            _ => {}
        }
    }
    if let Some(h) = h.as_deref() {
        if h != "entry" {
            return Err(format!("h={h} não é suportado: só h=entry"));
        }
    }
    fields.photos = photo_urls
        .into_iter()
        .enumerate()
        .map(|(index, url)| PhotoInput {
            url,
            alt: photo_alts.get(index).cloned(),
        })
        .collect();
    fields_to_draft(fields)
}

/// Um valor de propriedade Micropub em texto: string pura, ou o
/// `value` do objeto `{value, html}` (o corpo do Trama é Markdown;
/// o HTML do cliente é descartado, nunca vira corpo).
fn property_text(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::String(text) => Some(text.clone()),
        serde_json::Value::Object(object) => object
            .get("value")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        _ => None,
    }
}

fn property_list<'a>(
    properties: &'a serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Vec<&'a serde_json::Value> {
    match properties.get(key) {
        Some(serde_json::Value::Array(items)) => items.iter().collect(),
        Some(single) => vec![single],
        None => Vec::new(),
    }
}

fn property_first(
    properties: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Option<String> {
    property_list(properties, key)
        .into_iter()
        .find_map(property_text)
}

/// Uma foto da propriedade `photo` em JSON: a URL em texto puro
/// (sem alt — o validador barra na criação) ou o objeto da spec
/// Micropub, `{"value": "<url>", "alt": "<texto>"}`.
fn photo_from_json(value: &serde_json::Value) -> Option<PhotoInput> {
    match value {
        serde_json::Value::String(url) => Some(PhotoInput {
            url: url.clone(),
            alt: None,
        }),
        serde_json::Value::Object(object) => {
            let url = object
                .get("value")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)?;
            let alt = object
                .get("alt")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string);
            Some(PhotoInput { url, alt })
        }
        _ => None,
    }
}

/// JSON Micropub: `{"type": ["h-entry"], "properties": {...}}`.
/// Quem chama já despachou o `action` (update/delete/undelete,
/// #42): este caminho é só criação, e `action` não chega aqui.
fn draft_from_json(value: &serde_json::Value) -> Result<EntryDraft, String> {
    let object = value
        .as_object()
        .ok_or_else(|| "corpo JSON precisa ser um objeto".to_string())?;
    let is_entry = match object.get("type") {
        Some(serde_json::Value::Array(types)) => {
            types.iter().any(|kind| kind.as_str() == Some("h-entry"))
        }
        Some(serde_json::Value::String(kind)) => kind == "h-entry",
        _ => false,
    };
    if !is_entry {
        return Err("type precisa ser h-entry".to_string());
    }
    let empty = serde_json::Map::new();
    let properties = object
        .get("properties")
        .and_then(serde_json::Value::as_object)
        .unwrap_or(&empty);
    let mut fields = MicropubFields {
        name: property_first(properties, "name"),
        content: property_first(properties, "content"),
        summary: property_first(properties, "summary"),
        categories: property_list(properties, "category")
            .into_iter()
            .filter_map(property_text)
            .collect(),
        published: property_first(properties, "published"),
        visibility: property_first(properties, "visibility"),
        photos: property_list(properties, "photo")
            .into_iter()
            .filter_map(photo_from_json)
            .collect(),
        syndication: property_list(properties, "syndication")
            .into_iter()
            .filter_map(property_text)
            .collect(),
        interaction: InteractionInput::default(),
    };
    // Interações (#43): a presença da chave declara a família
    // (mesmo com a lista vazia ou só com valores vazios — quem
    // recusa a reação sem alvo é o validador), e cada valor
    // textual é um alvo dela.
    for (key, family) in [
        ("in-reply-to", InteractionFamily::Reply),
        ("like-of", InteractionFamily::Like),
        ("repost-of", InteractionFamily::Repost),
        ("bookmark-of", InteractionFamily::Bookmark),
    ] {
        if properties.contains_key(key) {
            fields.interaction.declare(family, String::new());
            for value in property_list(properties, key) {
                if let Some(text) = property_text(value) {
                    fields.interaction.declare(family, text);
                }
            }
        }
    }
    fields_to_draft(fields)
}

/// A criação a partir do rascunho já traduzido, qualquer que
/// seja o formato de entrada: `201` com `Location` na URL
/// canônica, ou o erro nomeado correspondente.
fn micropub_create_draft(state: &AppState, draft: Result<EntryDraft, String>) -> Response {
    let draft = match draft {
        Ok(draft) => draft,
        Err(message) => return invalid_request(&message),
    };
    match create_entry(state, draft) {
        Ok(entry) => (
            StatusCode::CREATED,
            [(header::LOCATION, entry.canonical_url)],
        )
            .into_response(),
        Err(CreateEntryError::Validation(message)) => invalid_request(&message),
        Err(CreateEntryError::NotConfigured) => micropub_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "server_error",
            "instância ainda não configurada",
        ),
        Err(CreateEntryError::Storage(_)) => micropub_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            "falha ao gravar a entrada",
        ),
    }
}

// ---- Gestão: update, delete, undelete (ticket #42, SPEC-018) -----------------

/// Um valor de propriedade num pedido de update: texto, ou foto
/// (URL + alt) quando a propriedade é `photo`.
enum PropValue {
    Text(String),
    Photo(PhotoInput),
}

impl PropValue {
    /// O texto do valor: o próprio texto, ou a URL da foto.
    fn as_text(&self) -> String {
        match self {
            PropValue::Text(text) => text.clone(),
            PropValue::Photo(photo) => photo.url.clone(),
        }
    }

    /// O anexo de um valor de `photo`: o objeto com alt, ou o
    /// texto tratado como URL sem alt (o validador do core barra
    /// foto sem alt na gravação, como na criação).
    fn photo_attachment(&self) -> MediaAttachment {
        match self {
            PropValue::Photo(photo) => PhotoInput {
                url: photo.url.clone(),
                alt: photo.alt.clone(),
            }
            .into_attachment(),
            PropValue::Text(url) => PhotoInput {
                url: url.clone(),
                alt: None,
            }
            .into_attachment(),
        }
    }
}

/// As operações de um update já parseadas, qualquer que seja o
/// formato de entrada: `replace` e `add` por propriedade,
/// `delete` com valores e `delete` de propriedade inteira.
#[derive(Default)]
struct UpdateOps {
    replace: Vec<(String, Vec<PropValue>)>,
    add: Vec<(String, Vec<PropValue>)>,
    delete_values: Vec<(String, Vec<PropValue>)>,
    delete_props: Vec<String>,
}

fn push_op(list: &mut Vec<(String, Vec<PropValue>)>, prop: &str, value: PropValue) {
    if let Some((_, values)) = list.iter_mut().find(|(name, _)| name == prop) {
        values.push(value);
    } else {
        list.push((prop.to_string(), vec![value]));
    }
}

/// As propriedades que o update conhece — o vocabulário da
/// criação (#40/#41). Fora dele é erro nomeado: ignorar em
/// silêncio um campo que o cliente acha que editou mentiria.
const EDITABLE_PROPERTIES: [&str; 8] = [
    "name",
    "content",
    "summary",
    "category",
    "published",
    "visibility",
    "photo",
    "syndication",
];

fn check_property(prop: &str) -> Result<(), String> {
    if EDITABLE_PROPERTIES.contains(&prop) {
        Ok(())
    } else {
        Err(format!("propriedade não suportada no update: {prop}"))
    }
}

/// A chave de uma operação em form-encoded: `replace[content]`,
/// `add[category][]`, `delete[photo]` — devolve (operação,
/// propriedade). Qualquer outra forma é `None`.
fn bracket_key(key: &str) -> Option<(&str, &str)> {
    let key = key.strip_suffix("[]").unwrap_or(key);
    let (op, rest) = key.split_once('[')?;
    let prop = rest.strip_suffix(']')?;
    if prop.is_empty() || prop.contains(['[', ']']) {
        return None;
    }
    Some((op, prop))
}

/// O pedido de gestão em form-encoded: `action` + `url`, e no
/// update os pares com colchetes (`replace[prop]=valor`,
/// repetidos para vários valores; `delete[prop]=` com valor
/// vazio remove a propriedade inteira). Foto em form é URL sem
/// alt — alt em update é do formato JSON, como a spec desenha o
/// objeto de foto.
fn action_from_form(
    pairs: &[(String, String)],
    action: &str,
) -> Result<(String, UpdateOps), String> {
    let mut url: Option<String> = None;
    let mut ops = UpdateOps::default();
    for (key, value) in pairs {
        match key.as_str() {
            "action" | "access_token" => {}
            "url" => url = Some(value.clone()),
            _ => {
                if action != "update" {
                    continue;
                }
                let Some((op, prop)) = bracket_key(key) else {
                    return Err(format!(
                        "campo não suportado no update: {key} \
                         (use replace[prop], add[prop] ou delete[prop])"
                    ));
                };
                check_property(prop)?;
                let parsed = if prop == "photo" {
                    PropValue::Photo(PhotoInput {
                        url: value.clone(),
                        alt: None,
                    })
                } else {
                    PropValue::Text(value.clone())
                };
                match op {
                    "replace" => push_op(&mut ops.replace, prop, parsed),
                    "add" => push_op(&mut ops.add, prop, parsed),
                    "delete" => {
                        if value.is_empty() {
                            if !ops.delete_props.iter().any(|name| name == prop) {
                                ops.delete_props.push(prop.to_string());
                            }
                        } else {
                            push_op(&mut ops.delete_values, prop, parsed);
                        }
                    }
                    _ => return Err(format!("operação de update desconhecida: {op}")),
                }
            }
        }
    }
    let url = url
        .map(|url| url.trim().to_string())
        .filter(|url| !url.is_empty())
        .ok_or_else(|| "campo url ausente".to_string())?;
    Ok((url, ops))
}

/// Os valores de uma propriedade num mapa de operação JSON:
/// lista, ou valor único tratado como lista de um. `photo`
/// aceita o objeto `{"value", "alt"}` da spec; as demais, texto
/// (ou o `value` do objeto `{value, html}`).
fn json_prop_values(prop: &str, value: &serde_json::Value) -> Result<Vec<PropValue>, String> {
    let items: Vec<&serde_json::Value> = match value {
        serde_json::Value::Array(items) => items.iter().collect(),
        single => vec![single],
    };
    items
        .into_iter()
        .map(|item| {
            if prop == "photo" {
                photo_from_json(item)
                    .map(PropValue::Photo)
                    .ok_or_else(|| "valor inválido para a propriedade photo".to_string())
            } else {
                property_text(item)
                    .map(PropValue::Text)
                    .ok_or_else(|| format!("valor inválido para a propriedade {prop}"))
            }
        })
        .collect()
}

fn json_op_map(
    object: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<Vec<(String, Vec<PropValue>)>, String> {
    let Some(value) = object.get(key) else {
        return Ok(Vec::new());
    };
    let Some(map) = value.as_object() else {
        return Err(format!("{key} precisa ser um objeto de propriedades"));
    };
    let mut ops = Vec::new();
    for (prop, values) in map {
        check_property(prop)?;
        ops.push((prop.clone(), json_prop_values(prop, values)?));
    }
    Ok(ops)
}

/// O pedido de gestão em JSON: `{"action", "url", "replace",
/// "add", "delete"}`. O `delete` tem duas formas na spec: mapa
/// de propriedade para valores a remover, ou lista de nomes de
/// propriedade a remover inteiras.
fn action_from_json(
    object: &serde_json::Map<String, serde_json::Value>,
    action: &str,
) -> Result<(String, UpdateOps), String> {
    let url = object
        .get("url")
        .and_then(serde_json::Value::as_str)
        .map(|url| url.trim().to_string())
        .filter(|url| !url.is_empty())
        .ok_or_else(|| "campo url ausente".to_string())?;
    if action != "update" {
        return Ok((url, UpdateOps::default()));
    }
    let mut ops = UpdateOps {
        replace: json_op_map(object, "replace")?,
        add: json_op_map(object, "add")?,
        ..Default::default()
    };
    match object.get("delete") {
        None => {}
        Some(serde_json::Value::Array(names)) => {
            for name in names {
                let Some(prop) = name.as_str() else {
                    return Err("delete como lista pede nomes de propriedade".to_string());
                };
                check_property(prop)?;
                ops.delete_props.push(prop.to_string());
            }
        }
        Some(serde_json::Value::Object(_)) => {
            ops.delete_values = json_op_map(object, "delete")?;
        }
        Some(_) => {
            return Err("delete precisa ser objeto ou lista de propriedades".to_string());
        }
    }
    Ok((url, ops))
}

/// O desfecho de procurar o post de uma ação pela URL canônica,
/// enxergando o tombstone (a leitura de gestão do storage,
/// SPEC-018): as leituras públicas filtram apagadas, mas quem
/// administra precisa distinguir viva, excluída e inexistente —
/// cada uma tem o seu erro nomeado.
enum Resolved {
    Live(UniversalEntry),
    Deleted(UniversalEntry),
    Missing,
}

fn resolve_post(state: &AppState, url: &str) -> Result<Resolved, Response> {
    match state.store.entry_by_canonical_url_including_deleted(url) {
        Ok(Some((entry, None))) => Ok(Resolved::Live(entry)),
        Ok(Some((entry, Some(_)))) => Ok(Resolved::Deleted(entry)),
        Ok(None) => Ok(Resolved::Missing),
        Err(_) => Err(micropub_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            "falha ao ler o post",
        )),
    }
}

fn post_not_found() -> Response {
    invalid_request("post não encontrado para a URL informada")
}

fn first_text(values: &[PropValue]) -> String {
    values.first().map(PropValue::as_text).unwrap_or_default()
}

/// O texto único de uma propriedade de valor único: aparado, e
/// vazio vira `None` — a mesma leitura da criação.
fn single_text(values: &[PropValue]) -> Option<String> {
    let text = first_text(values).trim().to_string();
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

fn text_list(values: &[PropValue]) -> Vec<String> {
    values
        .iter()
        .map(|value| value.as_text().trim().to_string())
        .filter(|text| !text.is_empty())
        .collect()
}

/// O estado editável do post durante um update: nasce do post
/// atual, as operações mexem nele e no fim ele vira `EntryDraft`
/// — o mesmo rascunho que a edição do painel monta. Propriedade
/// não citada fica como está, inclusive anexos com metadados já
/// enriquecidos e o contexto de interação (que esta fatia não
/// edita).
struct UpdateState {
    title: Option<String>,
    content: String,
    summary: Option<String>,
    categories: Vec<String>,
    published: String,
    published_changed: bool,
    visibility: Visibility,
    visibility_changed: bool,
    attachments: Vec<MediaAttachment>,
    /// As cópias **declaradas** da entrada (os registros
    /// `indie_web` gravados por esta porta, #76/SPEC-028): é
    /// este conjunto que as operações sobre `syndication`
    /// governam. Registros de pipeline, de outros protocolos,
    /// não passam por aqui. Quem monta o estado (`micropub_update`)
    /// semeia o conjunto a partir da tabela; o `from_entry` não
    /// tem a tabela e nasce vazio.
    syndicated: Vec<String>,
    syndicated_changed: bool,
}

impl UpdateState {
    fn from_entry(entry: &UniversalEntry) -> Self {
        Self {
            title: entry.title.clone(),
            content: entry.body_markdown.clone(),
            summary: entry.summary.clone(),
            categories: entry.tags.clone(),
            published: entry.published_at.clone(),
            published_changed: false,
            visibility: entry.visibility,
            visibility_changed: false,
            attachments: entry.attachments.clone(),
            syndicated: Vec::new(),
            syndicated_changed: false,
        }
    }

    fn apply(&mut self, ops: UpdateOps) -> Result<(), String> {
        for (prop, values) in &ops.replace {
            self.replace(prop, values)?;
        }
        for (prop, values) in &ops.add {
            self.add(prop, values)?;
        }
        for (prop, values) in &ops.delete_values {
            self.delete_values(prop, values)?;
        }
        for prop in &ops.delete_props {
            self.delete_prop(prop)?;
        }
        Ok(())
    }

    fn replace(&mut self, prop: &str, values: &[PropValue]) -> Result<(), String> {
        match prop {
            "name" => self.title = single_text(values),
            "content" => self.content = first_text(values),
            "summary" => self.summary = single_text(values),
            "category" => self.categories = text_list(values),
            "published" => {
                let value = first_text(values).trim().to_string();
                if value.is_empty() {
                    return Err("published não pode ser vazio".to_string());
                }
                self.published = value;
                self.published_changed = true;
            }
            "visibility" => {
                self.visibility = parse_visibility(first_text(values).trim())?;
                self.visibility_changed = true;
            }
            "photo" => {
                self.attachments = values.iter().map(PropValue::photo_attachment).collect();
            }
            "syndication" => {
                // O conjunto declarado passa a ser exatamente o
                // dos valores, sem repetição (#76, SPEC-028).
                let mut urls: Vec<String> = Vec::new();
                for url in text_list(values) {
                    if !urls.contains(&url) {
                        urls.push(url);
                    }
                }
                self.syndicated = urls;
                self.syndicated_changed = true;
            }
            _ => return Err(format!("propriedade não suportada no update: {prop}")),
        }
        Ok(())
    }

    fn add(&mut self, prop: &str, values: &[PropValue]) -> Result<(), String> {
        match prop {
            // Lista: anexa sem duplicar, como a spec manda.
            "category" => {
                for tag in text_list(values) {
                    if !self.categories.contains(&tag) {
                        self.categories.push(tag);
                    }
                }
                Ok(())
            }
            "photo" => {
                for value in values {
                    let url = value.as_text();
                    if !self.attachments.iter().any(|a| a.url == url) {
                        self.attachments.push(value.photo_attachment());
                    }
                }
                Ok(())
            }
            // Lista declarada: anexa sem duplicar, como `category`.
            "syndication" => {
                for url in text_list(values) {
                    if !self.syndicated.contains(&url) {
                        self.syndicated.push(url);
                    }
                }
                self.syndicated_changed = true;
                Ok(())
            }
            // Valor único não tem a que anexar: `add` é `replace`.
            _ => self.replace(prop, values),
        }
    }

    fn delete_values(&mut self, prop: &str, values: &[PropValue]) -> Result<(), String> {
        match prop {
            "category" => {
                let remove = text_list(values);
                self.categories.retain(|tag| !remove.contains(tag));
            }
            "photo" => {
                let urls: Vec<String> = values.iter().map(PropValue::as_text).collect();
                self.attachments.retain(|a| !urls.contains(&a.url));
            }
            "syndication" => {
                let remove = text_list(values);
                self.syndicated.retain(|url| !remove.contains(url));
                self.syndicated_changed = true;
            }
            "name" => {
                if self
                    .title
                    .as_deref()
                    .is_some_and(|title| text_list(values).iter().any(|v| v == title))
                {
                    self.title = None;
                }
            }
            "summary" => {
                if self
                    .summary
                    .as_deref()
                    .is_some_and(|summary| text_list(values).iter().any(|v| v == summary))
                {
                    self.summary = None;
                }
            }
            "content" => {
                if text_list(values).iter().any(|v| v == &self.content) {
                    self.content = String::new();
                }
            }
            // Remover o valor atual de `published`/`visibility`
            // é remover a propriedade — e ela não pode ser
            // removida (ver `delete_prop`). Valor que não é o
            // atual não remove nada.
            "published" => {
                if text_list(values).iter().any(|v| v == &self.published) {
                    return Err(
                        "a propriedade published não pode ser removida; use replace para trocá-la"
                            .to_string(),
                    );
                }
            }
            "visibility" => {
                if text_list(values)
                    .iter()
                    .any(|v| v == self.visibility.as_str())
                {
                    return Err(
                        "a propriedade visibility não pode ser removida; use replace para trocá-la"
                            .to_string(),
                    );
                }
            }
            _ => return Err(format!("propriedade não suportada no update: {prop}")),
        }
        Ok(())
    }

    fn delete_prop(&mut self, prop: &str) -> Result<(), String> {
        match prop {
            "name" => self.title = None,
            "summary" => self.summary = None,
            "content" => self.content = String::new(),
            "category" => self.categories.clear(),
            "photo" => self.attachments.clear(),
            "syndication" => {
                self.syndicated.clear();
                self.syndicated_changed = true;
            }
            "published" | "visibility" => {
                return Err(format!(
                    "a propriedade {prop} não pode ser removida; use replace para trocá-la"
                ));
            }
            _ => return Err(format!("propriedade não suportada no update: {prop}")),
        }
        Ok(())
    }
}

/// A URL pública de um registro de sindicação: o `public_url`
/// quando existe; senão o `external_id`, quando ele próprio é
/// http(s) — a mesma seleção da derivação do storage (SPEC-026).
fn syndication_url(record: &SyndicationRecord) -> Option<String> {
    let candidate = record
        .public_url
        .as_deref()
        .unwrap_or(record.external_id.as_str());
    let trimmed = candidate.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("https://") || lower.starts_with("http://") {
        Some(trimmed.to_string())
    } else {
        None
    }
}

/// As cópias **declaradas** de uma entrada: os registros
/// `indie_web` publicados, na ordem da tabela (#76, SPEC-028).
/// É o conjunto que o update de `syndication` governa; registros
/// de pipeline, de outros protocolos, ficam fora.
fn declared_syndications(state: &AppState, entry_id: &str) -> Vec<String> {
    state
        .store
        .syndications_of(entry_id)
        .unwrap_or_default()
        .iter()
        .filter(|record| {
            record.protocol == Protocol::IndieWeb && record.status == SyndicationStatus::Published
        })
        .filter_map(syndication_url)
        .collect()
}

/// `action=update`: monta o estado editado sobre o post atual e
/// passa pelo mesmo caminho da edição do painel — `apply_draft`,
/// enriquecimento de mídia local, validação do core, gravação e
/// `publish_effects`. Slug e URL canônica são estáveis, como no
/// painel, então a URL nunca muda e a resposta é `204` (a spec
/// pede `201` com `Location` só quando a URL muda).
fn micropub_update(state: &AppState, url: &str, ops: UpdateOps) -> Response {
    let entry = match resolve_post(state, url) {
        Ok(Resolved::Live(entry)) => entry,
        Ok(Resolved::Deleted(_)) => {
            return invalid_request(
                "post excluído não pode ser editado; restaure com action=undelete",
            );
        }
        Ok(Resolved::Missing) => return post_not_found(),
        Err(response) => return response,
    };
    // O conjunto declarado nasce da tabela, não da entrada: é
    // sobre ele que as operações de `syndication` trabalham.
    let declared_before = declared_syndications(state, &entry.id);
    let mut update = UpdateState::from_entry(&entry);
    update.syndicated = declared_before.clone();
    if let Err(message) = update.apply(ops) {
        return invalid_request(&message);
    }
    let syndicated_changed = update.syndicated_changed;
    let declared_after = update.syndicated.clone();
    let was_live = is_live(&entry);
    let was_draft = is_draft(&entry);
    let published_changed = update.published_changed;
    let published = update.published.clone();
    let entry_type = if !update.attachments.is_empty() {
        EntryType::Photo
    } else if update.title.is_some() {
        EntryType::Article
    } else {
        EntryType::Note
    };
    let draft = EntryDraft {
        entry_type,
        title: update.title,
        summary: update.summary,
        body_markdown: update.content,
        tags: update.categories,
        attachments: update.attachments,
        interaction: entry.interaction.clone(),
        visibility: update.visibility,
        // Rascunho do painel continua rascunho — salvo se o
        // update trocou a visibilidade de propósito, caso em que
        // ele sai do rascunho para a visibilidade declarada.
        draft: was_draft && !update.visibility_changed,
        published_at: None,
        // A edição não passa pela criação: o conjunto declarado
        // é sincronizado com a tabela mais abaixo, não pelo
        // rascunho (#76, SPEC-028).
        syndicated: Vec::new(),
    };
    let mut entry = entry;
    apply_draft(&mut entry, draft);
    if syndicated_changed {
        // O `syndicated` que o validador confere é a união de
        // sempre — cópias de pipeline intactas — com o conjunto
        // declarado NOVO no lugar do antigo: URL declarada
        // inválida é recusada pelo mesmo validador do create.
        let mut uniao: Vec<String> = entry
            .syndicated
            .iter()
            .filter(|url| !declared_before.contains(url))
            .cloned()
            .collect();
        for url in &declared_after {
            if !uniao.contains(url) {
                uniao.push(url.clone());
            }
        }
        entry.syndicated = uniao;
    }
    enrich_local_media(state, &mut entry);
    // O `apply_draft` não toca a data (a criação a fixa antes
    // dele); `published` substituído é aplicado aqui, como o
    // painel faria pela edição completa.
    if published_changed {
        entry.published_at = published;
    }
    entry.updated_at = Some(now());
    if let Err(error) = EntryValidator::validate(&entry, RESERVED_SLUGS) {
        return invalid_request(&error.to_string());
    }
    if state.store.save_entry(&entry).is_err() {
        return micropub_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            "falha ao gravar a entrada",
        );
    }
    if syndicated_changed {
        // Sincroniza a tabela com o conjunto declarado novo:
        // saem os registros que não estão mais, entram os novos.
        // Sem operação sobre `syndication`, nada aqui roda e
        // nenhum registro muda (#76, SPEC-028).
        let sync = sync_declared_syndications(state, &entry, &declared_before, &declared_after);
        if sync.is_err() {
            return micropub_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "server_error",
                "falha ao sincronizar as cópias declaradas",
            );
        }
    }
    if is_live(&entry) {
        publish_effects(state, &entry, was_live);
    }
    StatusCode::NO_CONTENT.into_response()
}

/// A sincronização das cópias declaradas de um update: remove os
/// registros `indie_web` que saíram do conjunto e grava os que
/// entraram, pela porta própria do storage.
fn sync_declared_syndications(
    state: &AppState,
    entry: &UniversalEntry,
    declared_before: &[String],
    declared_after: &[String],
) -> Result<(), trama_core::CoreError> {
    for url in declared_before {
        if !declared_after.contains(url) {
            state
                .store
                .remove_syndication(&entry.id, Protocol::IndieWeb, url)?;
        }
    }
    for url in declared_after {
        if !declared_before.contains(url) {
            let record = SyndicationRecord {
                protocol: Protocol::IndieWeb,
                external_id: url.clone(),
                external_cid: None,
                public_url: Some(url.clone()),
                status: SyndicationStatus::Published,
                synced_at: now(),
            };
            state.store.record_syndication(&entry.id, &record)?;
        }
    }
    Ok(())
}

/// `action=delete`: a exclusão do painel por outra porta — o
/// caminho compartilhado `soft_delete_entry` (Delete AP com a
/// entrada viva, soft delete, entrega enfileirada).
fn micropub_delete(state: &AppState, url: &str) -> Response {
    let entry = match resolve_post(state, url) {
        Ok(Resolved::Live(entry)) => entry,
        Ok(Resolved::Deleted(_)) => return invalid_request("post já está excluído"),
        Ok(Resolved::Missing) => return post_not_found(),
        Err(response) => return response,
    };
    match soft_delete_entry(state, &entry) {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(_) => micropub_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            "falha ao excluir a entrada",
        ),
    }
}

/// `action=undelete`: o espelho da exclusão, pela primitiva
/// `restore_entry` do storage. Restaurado um post vivo, os
/// efeitos de publicação saem como criação — o lado remoto
/// recebeu um Delete, e a volta do post é um objeto novo para
/// ele (SPEC-018).
fn micropub_undelete(state: &AppState, url: &str) -> Response {
    let entry = match resolve_post(state, url) {
        Ok(Resolved::Deleted(entry)) => entry,
        Ok(Resolved::Live(_)) => return invalid_request("post não está excluído"),
        Ok(Resolved::Missing) => return post_not_found(),
        Err(response) => return response,
    };
    match state.store.restore_entry(&entry.id) {
        Ok(true) => {
            if is_live(&entry) {
                publish_effects(state, &entry, false);
            }
            StatusCode::NO_CONTENT.into_response()
        }
        Ok(false) => invalid_request("post não está excluído"),
        Err(_) => micropub_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            "falha ao restaurar a entrada",
        ),
    }
}

/// O despacho das ações de gestão: nome desconhecido é erro
/// nomeado, e o parsing do formato (form ou JSON) só roda para
/// ação conhecida.
fn micropub_action(
    state: &AppState,
    action: &str,
    parse: impl FnOnce(&str) -> Result<(String, UpdateOps), String>,
) -> Response {
    match action {
        "update" | "delete" | "undelete" => {}
        other => {
            return invalid_request(&format!(
                "action={other} não é suportada (use update, delete ou undelete)"
            ));
        }
    }
    let (url, ops) = match parse(action) {
        Ok(pair) => pair,
        Err(message) => return invalid_request(&message),
    };
    match action {
        "update" => micropub_update(state, &url, ops),
        "delete" => micropub_delete(state, &url),
        _ => micropub_undelete(state, &url),
    }
}

/// POST /micropub: sem `action`, cria note/article/photo (#40,
/// #41); com `action`, despacha a gestão do post (#42). A régua
/// roda antes do parsing — sem token válido nem o corpo é lido
/// como pedido.
pub async fn micropub_post(
    Extension(state): Extension<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(response) = authorize_api(&state, &headers, SCOPE_POST_WRITE) {
        return response;
    }
    let is_json = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.contains("application/json"));
    if is_json {
        let value: serde_json::Value = match serde_json::from_slice(&body) {
            Ok(value) => value,
            Err(_) => return invalid_request("corpo JSON inválido"),
        };
        let Some(object) = value.as_object() else {
            return invalid_request("corpo JSON precisa ser um objeto");
        };
        if let Some(action) = object.get("action") {
            let Some(action) = action.as_str() else {
                return invalid_request("action precisa ser texto");
            };
            let action = action.to_string();
            return micropub_action(&state, &action, |name| action_from_json(object, name));
        }
        return micropub_create_draft(&state, draft_from_json(&value));
    }
    let pairs = form_pairs(&body);
    let action = pairs
        .iter()
        .find(|(key, _)| key == "action")
        .map(|(_, value)| value.trim().to_string())
        .filter(|value| !value.is_empty());
    if let Some(action) = action {
        return micropub_action(&state, &action, |name| action_from_form(&pairs, name));
    }
    micropub_create_draft(&state, draft_from_form(&pairs))
}

/// POST /micropub/media: o media endpoint (ticket #41,
/// SPEC-017). A régua roda antes de qualquer campo ser lido —
/// sem token com `media:upload`, o corpo nem é interpretado.
/// O arquivo do campo `file` passa pelo MESMO pipeline da
/// `trama-media` que o upload do painel usa (`MediaStore::store`:
/// tipo da assinatura, imagem re-encodada sem EXIF, nome por
/// hash); sucesso é `201` com `Location` na URL pública da
/// mídia, a que o caminho `GET /media/{arquivo}` serve.
pub async fn micropub_media_upload(
    Extension(state): Extension<Arc<AppState>>,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> Response {
    if let Err(response) = authorize_api(&state, &headers, SCOPE_MEDIA_UPLOAD) {
        return response;
    }
    let base = match state.store.actor_profile() {
        Ok(Some(profile)) => profile.base_url.trim_end_matches('/').to_string(),
        Ok(None) => {
            return micropub_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "server_error",
                "instância ainda não configurada",
            )
        }
        Err(_) => {
            return micropub_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "server_error",
                "falha ao ler o perfil da instância",
            )
        }
    };
    let Some(media) = &state.media else {
        return micropub_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "server_error",
            "mídia local não configurada nesta instância",
        );
    };
    let mut file_bytes: Option<Bytes> = None;
    while let Ok(Some(field)) = multipart.next_field().await {
        if field.name() == Some("file") {
            match field.bytes().await {
                Ok(bytes) => file_bytes = Some(bytes),
                Err(_) => return invalid_request("falha ao ler o arquivo enviado"),
            }
        } else {
            // Campo que não é o arquivo: consome e ignora — o
            // alt, por exemplo, mora na criação do post, não aqui.
            let _ = field.bytes().await;
        }
    }
    let Some(bytes) = file_bytes.filter(|bytes| !bytes.is_empty()) else {
        return invalid_request("campo file ausente ou vazio");
    };
    match media.store(&bytes) {
        Ok(stored) => (
            StatusCode::CREATED,
            [(header::LOCATION, format!("{base}{}", stored.url_path()))],
        )
            .into_response(),
        Err(MediaError::Io(_)) => micropub_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            "falha ao gravar a mídia",
        ),
        // A recusa do pipeline (vazio, SVG, tipo não suportado,
        // imagem inválida, acima do teto) tem mensagem legível —
        // é a mesma que o painel mostra à operadora.
        Err(error) => invalid_request(&error.to_string()),
    }
}

#[derive(Debug, Deserialize)]
pub struct MicropubQuery {
    #[serde(default)]
    q: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    limit: Option<u32>,
    #[serde(default)]
    offset: Option<u32>,
}

/// A representação de origem de um post (`q=source`, #42): as
/// propriedades Micropub do post vivo, no formato que os
/// clientes usam para editar. Só entram propriedades presentes;
/// `photo` é texto puro sem alt e objeto `{"value", "alt"}` com
/// alt — o mesmo formato que a criação aceita, para a volta
/// `q=source` → update ser simétrica. `visibility` entra sempre:
/// é do vocabulário desta casa (#40), e omiti-la faria o cliente
/// que edita a partir do `q=source` perder a visibilidade do
/// post. Post excluído é erro, não representação (SPEC-018): o
/// tombstone é registro interno, não um post editável.
fn micropub_source(state: &AppState, url: &str) -> Response {
    let entry = match resolve_post(state, url) {
        Ok(Resolved::Live(entry)) => entry,
        Ok(Resolved::Deleted(_)) => {
            return invalid_request("post excluído não tem representação de origem");
        }
        Ok(Resolved::Missing) => return post_not_found(),
        Err(response) => return response,
    };
    Json(entry_source_object(&entry, false)).into_response()
}

/// O objeto mf2 de um post pro `q=source`: as propriedades
/// Micropub do post vivo. Com `com_url`, entra também a
/// propriedade `url` com a URL canônica — é o objeto da lista
/// (#87, SPEC-031), onde cada item precisa ser endereçável
/// pra edição; o unitário, chamado pela URL, não a repete.
fn entry_source_object(entry: &UniversalEntry, com_url: bool) -> serde_json::Value {
    let mut properties = serde_json::Map::new();
    if let Some(title) = entry
        .title
        .as_deref()
        .map(str::trim)
        .filter(|title| !title.is_empty())
    {
        properties.insert("name".to_string(), serde_json::json!([title]));
    }
    if !entry.body_markdown.is_empty() {
        properties.insert(
            "content".to_string(),
            serde_json::json!([entry.body_markdown]),
        );
    }
    if let Some(summary) = entry
        .summary
        .as_deref()
        .map(str::trim)
        .filter(|summary| !summary.is_empty())
    {
        properties.insert("summary".to_string(), serde_json::json!([summary]));
    }
    if !entry.tags.is_empty() {
        properties.insert("category".to_string(), serde_json::json!(entry.tags));
    }
    properties.insert(
        "published".to_string(),
        serde_json::json!([entry.published_at.clone()]),
    );
    let photos: Vec<serde_json::Value> = entry
        .attachments
        .iter()
        .filter(|attachment| attachment.kind == MediaKind::Image)
        .map(|attachment| {
            match attachment
                .alt_text
                .as_deref()
                .map(str::trim)
                .filter(|alt| !alt.is_empty())
            {
                Some(alt) => serde_json::json!({ "value": attachment.url, "alt": alt }),
                None => serde_json::json!(attachment.url),
            }
        })
        .collect();
    if !photos.is_empty() {
        properties.insert("photo".to_string(), serde_json::Value::Array(photos));
    }
    // As cópias publicadas, derivadas dos registros na leitura
    // (SPEC-026): o round-trip da propriedade que o create e o
    // update escrevem (#76, SPEC-028).
    if !entry.syndicated.is_empty() {
        properties.insert(
            "syndication".to_string(),
            serde_json::json!(entry.syndicated),
        );
    }
    properties.insert(
        "visibility".to_string(),
        serde_json::json!([entry.visibility.as_str()]),
    );
    if com_url {
        properties.insert(
            "url".to_string(),
            serde_json::json!([entry.canonical_url.clone()]),
        );
    }
    serde_json::json!({
        "type": ["h-entry"],
        "properties": properties,
    })
}

/// A lista do `q=source` sem URL (#87, SPEC-031): as entradas
/// vivas do tenant, mais recentes primeiro, cada uma no objeto
/// do `q=source` unitário com a `url` de cada uma. É a lista
/// de gestão de quem edita — apagadas ficam fora (a leitura
/// recente da store já as filtra) e todas as visibilidades
/// vivas entram. `limit` padrão 20 com teto de 100, `offset`
/// padrão 0; a página é cortada no SQL.
fn micropub_source_list(
    state: &AppState,
    limit: Option<u32>,
    offset: Option<u32>,
) -> Response {
    let limit = limit.unwrap_or(20).min(100);
    let offset = offset.unwrap_or(0);
    let entries = match state.store.recent_entries_page(limit, offset) {
        Ok(entries) => entries,
        Err(_) => {
            return micropub_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "server_error",
                "falha ao listar os posts",
            )
        }
    };
    let items: Vec<serde_json::Value> = entries
        .iter()
        .map(|entry| entry_source_object(entry, true))
        .collect();
    Json(serde_json::json!({ "items": items })).into_response()
}

/// GET /micropub: as consultas `q=`. O `q=config` é a
/// configuração da instância — o `media-endpoint` só é anunciado
/// quando a instância tem mídia local configurada e perfil de
/// operadora (#41): sem isso o endpoint responderia 503 a
/// qualquer upload, e anunciar um endpoint que não funciona
/// mentiria para o cliente — a mesma régua que o #40 aplicou
/// quando ele não existia. O `q=source` (#42) é gestão de post:
/// além do Bearer válido, exige o escopo `post:write`, como as
/// ações do POST.
pub async fn micropub_query(
    Extension(state): Extension<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<MicropubQuery>,
) -> Response {
    let info = match authenticate_bearer(&state, &headers) {
        Ok(info) => info,
        Err(response) => return response,
    };
    match query.q.as_deref() {
        Some("source") => {
            if let Err(response) = require_scope(&info, SCOPE_POST_WRITE) {
                return response;
            }
            // Com `url`: o post unitário. Sem `url`: a lista das
            // publicações recentes do tenant (#87, SPEC-031) —
            // é como o cliente descobre o que existe pra editar.
            match query
                .url
                .as_deref()
                .map(str::trim)
                .filter(|url| !url.is_empty())
            {
                Some(url) => micropub_source(&state, url),
                None => micropub_source_list(&state, query.limit, query.offset),
            }
        }
        Some("config") => {
            let mut config = serde_json::json!({
                "post-types": [
                    {
                        "type": "note",
                        "name": "Nota",
                        "properties": ["content", "category", "published", "visibility"],
                    },
                    {
                        "type": "article",
                        "name": "Artigo",
                        "properties": ["name", "content", "category", "published", "visibility"],
                    },
                    {
                        "type": "photo",
                        "name": "Foto",
                        "properties": ["photo", "content", "category", "published", "visibility"],
                    },
                    {
                        "type": "reply",
                        "name": "Resposta",
                        "properties": ["in-reply-to", "content", "name", "category", "published", "visibility"],
                    },
                    {
                        "type": "like",
                        "name": "Curtida",
                        "properties": ["like-of", "category", "published", "visibility"],
                    },
                    {
                        "type": "repost",
                        "name": "Repost",
                        "properties": ["repost-of", "category", "published", "visibility"],
                    },
                    {
                        "type": "bookmark",
                        "name": "Favorito",
                        "properties": ["bookmark-of", "name", "category", "published", "visibility"],
                    },
                ],
            });
            if state.media.is_some() {
                if let Ok(Some(profile)) = state.store.actor_profile() {
                    config["media-endpoint"] = serde_json::Value::String(
                        trama_adapter_indieweb::micropub_media_url(&profile.base_url),
                    );
                }
            }
            Json(config).into_response()
        }
        Some(other) => invalid_request(&format!("consulta q={other} ainda não é suportada")),
        None => invalid_request("parâmetro q ausente"),
    }
}
