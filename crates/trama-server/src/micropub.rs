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
//! Consultas nesta fatia: só `q=config`. Update/delete e
//! `q=source` são do #42; criar interações (reply/like/repost/
//! bookmark), do #43 — o que não é desta fatia é recusado com
//! erro nomeado, nunca fingido.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Multipart, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use serde::Deserialize;
use trama_core::{EntryType, MediaAttachment, MediaKind, Visibility};
use trama_media::MediaError;

use crate::api_auth::{authenticate_bearer, authorize_api, SCOPE_MEDIA_UPLOAD, SCOPE_POST_WRITE};
use crate::compose::{create_entry, mime_guess, CreateEntryError, EntryDraft};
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

/// Rascunho a partir dos campos já extraídos do pedido, qualquer
/// que seja o formato de entrada: `name` não vazio faz article,
/// sem `name` é note — a convenção da própria spec Micropub. Foto
/// declarada faz `photo`: é ela quem define o tipo, como o `name`
/// define o article.
#[derive(Default)]
struct MicropubFields {
    name: Option<String>,
    content: Option<String>,
    summary: Option<String>,
    categories: Vec<String>,
    published: Option<String>,
    visibility: Option<String>,
    photos: Vec<PhotoInput>,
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
    let entry_type = if !attachments.is_empty() {
        EntryType::Photo
    } else if title.is_some() {
        EntryType::Article
    } else {
        EntryType::Note
    };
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
        interaction: Default::default(),
        visibility,
        draft: false,
        published_at: fields
            .published
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty()),
    })
}

/// Form-encoded: `h=entry`, `name`, `content`, `category[]`
/// repetido (e `category` repetido, que clientes simples também
/// mandam), `published`, `visibility`, `photo`/`photo[]` com a
/// URL de cada foto e `photo_alt` com o alt de cada uma, na mesma
/// ordem. O parsing é por pares porque a spec usa chaves
/// repetidas e com colchetes, que o `Form` do axum não coleta
/// em lista.
fn draft_from_form(body: &[u8]) -> Result<EntryDraft, String> {
    let mut fields = MicropubFields::default();
    let mut h: Option<String> = None;
    let mut photo_urls: Vec<String> = Vec::new();
    let mut photo_alts: Vec<String> = Vec::new();
    for (key, value) in url::form_urlencoded::parse(body) {
        let value = value.into_owned();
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
/// `action` é update/delete — fatia do #42, recusada pelo nome.
fn draft_from_json(body: &[u8]) -> Result<EntryDraft, String> {
    let value: serde_json::Value =
        serde_json::from_slice(body).map_err(|_| "corpo JSON inválido".to_string())?;
    let object = value
        .as_object()
        .ok_or_else(|| "corpo JSON precisa ser um objeto".to_string())?;
    if object.contains_key("action") {
        return Err(
            "action (update/delete) ainda não é suportada; é a fatia do ticket #42".to_string(),
        );
    }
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
    let fields = MicropubFields {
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
    };
    fields_to_draft(fields)
}

/// POST /micropub: cria note/article. A régua roda antes do
/// parsing — sem token válido nem o corpo é lido como pedido.
pub async fn micropub_create(
    State(state): State<Arc<AppState>>,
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
    let draft = if is_json {
        draft_from_json(&body)
    } else {
        draft_from_form(&body)
    };
    let draft = match draft {
        Ok(draft) => draft,
        Err(message) => return invalid_request(&message),
    };
    match create_entry(&state, draft) {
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

/// POST /micropub/media: o media endpoint (ticket #41,
/// SPEC-017). A régua roda antes de qualquer campo ser lido —
/// sem token com `media:upload`, o corpo nem é interpretado.
/// O arquivo do campo `file` passa pelo MESMO pipeline da
/// `trama-media` que o upload do painel usa (`MediaStore::store`:
/// tipo da assinatura, imagem re-encodada sem EXIF, nome por
/// hash); sucesso é `201` com `Location` na URL pública da
/// mídia, a que o caminho `GET /media/{arquivo}` serve.
pub async fn micropub_media_upload(
    State(state): State<Arc<AppState>>,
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
}

/// GET /micropub?q=config: a configuração da instância. O
/// `media-endpoint` só é anunciado quando a instância tem mídia
/// local configurada e perfil de operadora (#41): sem isso o
/// endpoint responderia 503 a qualquer upload, e anunciar um
/// endpoint que não funciona mentiria para o cliente — a mesma
/// régua que o #40 aplicou quando ele não existia.
pub async fn micropub_query(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<MicropubQuery>,
) -> Response {
    if let Err(response) = authenticate_bearer(&state, &headers) {
        return response;
    }
    match query.q.as_deref() {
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
