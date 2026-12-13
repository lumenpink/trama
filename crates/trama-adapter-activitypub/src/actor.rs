//! Documento do actor `Person` e o perfil público que o alimenta.
//!
//! O servidor monta [`ApProfile`] a partir do `actor_profile` do storage
//! (chave pública e `key_id` gravados pelo setup de identidade, #5); aqui
//! só traduz para JSON-LD. Chave privada nunca passa por este crate.

use serde_json::{json, Map, Value};

use crate::{context, escape_html};

/// Perfil público da operadora na forma que o ActivityPub precisa.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ApProfile {
    pub handle: String,
    pub display_name: Option<String>,
    pub summary: Option<String>,
    pub avatar_url: Option<String>,
    pub header_url: Option<String>,
    /// Ex.: `https://lumen.pink` (barra final é tolerada).
    pub base_url: String,
    /// URI do actor gravada no setup; sem ela, deriva `{base}/ap/actor`.
    pub actor_uri: Option<String>,
    pub public_key_pem: Option<String>,
    /// `keyId` das HTTP Signatures; sem ele, deriva `{actor}#main-key`.
    pub key_id: Option<String>,
    /// Contas vinculadas (rel="me" na IndieWeb) — viram PropertyValue.
    pub rel_me: Vec<String>,
    /// URIs de actor anteriores/alternativos (semântica de migração).
    pub also_known_as: Vec<String>,
    pub manually_approves_followers: bool,
}

impl ApProfile {
    pub fn base(&self) -> &str {
        self.base_url.trim_end_matches('/')
    }

    pub fn actor_uri(&self) -> String {
        self.actor_uri
            .clone()
            .unwrap_or_else(|| format!("{}/ap/actor", self.base()))
    }

    pub fn key_id(&self) -> String {
        self.key_id
            .clone()
            .unwrap_or_else(|| format!("{}#main-key", self.actor_uri()))
    }

    pub fn inbox_uri(&self) -> String {
        format!("{}/ap/inbox", self.base())
    }

    pub fn outbox_uri(&self) -> String {
        format!("{}/ap/outbox", self.base())
    }

    pub fn followers_uri(&self) -> String {
        format!("{}/ap/followers", self.base())
    }

    pub fn following_uri(&self) -> String {
        format!("{}/ap/following", self.base())
    }

    pub fn shared_inbox_uri(&self) -> String {
        format!("{}/ap/shared-inbox", self.base())
    }

    /// Domínio do handle federado, derivado da `base_url`.
    pub fn domain(&self) -> String {
        let after_scheme = self
            .base()
            .split_once("://")
            .map(|(_, rest)| rest)
            .unwrap_or(self.base());
        after_scheme
            .split('/')
            .next()
            .unwrap_or(after_scheme)
            .to_ascii_lowercase()
    }

    /// `acct:handle@dominio`, a forma que o WebFinger resolve.
    pub fn acct(&self) -> String {
        format!("acct:{}@{}", self.handle, self.domain())
    }

    fn name(&self) -> &str {
        self.display_name
            .as_deref()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or(&self.handle)
    }
}

fn media_type_for(url: &str) -> Option<&'static str> {
    let path = url
        .split(['?', '#'])
        .next()
        .unwrap_or(url)
        .to_ascii_lowercase();
    if path.ends_with(".png") {
        Some("image/png")
    } else if path.ends_with(".jpg") || path.ends_with(".jpeg") {
        Some("image/jpeg")
    } else if path.ends_with(".webp") {
        Some("image/webp")
    } else if path.ends_with(".gif") {
        Some("image/gif")
    } else if path.ends_with(".avif") {
        Some("image/avif")
    } else {
        None
    }
}

fn image_object(url: &str) -> Value {
    let mut image = Map::new();
    image.insert("type".into(), json!("Image"));
    if let Some(media_type) = media_type_for(url) {
        image.insert("mediaType".into(), json!(media_type));
    }
    image.insert("url".into(), json!(url));
    Value::Object(image)
}

/// Documento JSON-LD do actor. Sem chave pública no perfil (setup ainda
/// não rodou), `publicKey` é omitido em vez de inventado — instância
/// remota não tem o que verificar e a falha fica visível.
pub fn actor_document(profile: &ApProfile) -> Value {
    let actor = profile.actor_uri();
    let mut doc = Map::new();
    doc.insert("@context".into(), context());
    doc.insert("id".into(), json!(actor));
    doc.insert("type".into(), json!("Person"));
    doc.insert("preferredUsername".into(), json!(profile.handle));
    doc.insert("name".into(), json!(profile.name()));
    if let Some(summary) = &profile.summary {
        // Mastodon espera HTML no summary; o perfil guarda texto puro.
        doc.insert(
            "summary".into(),
            json!(format!("<p>{}</p>", escape_html(summary))),
        );
    }
    doc.insert("url".into(), json!(format!("{}/", profile.base())));
    doc.insert("inbox".into(), json!(profile.inbox_uri()));
    doc.insert("outbox".into(), json!(profile.outbox_uri()));
    doc.insert("followers".into(), json!(profile.followers_uri()));
    doc.insert("following".into(), json!(profile.following_uri()));
    doc.insert(
        "endpoints".into(),
        json!({ "sharedInbox": profile.shared_inbox_uri() }),
    );
    doc.insert(
        "manuallyApprovesFollowers".into(),
        json!(profile.manually_approves_followers),
    );
    doc.insert("discoverable".into(), json!(true));
    // Indexação por busca de instância remota é opt-in, não padrão.
    doc.insert("indexable".into(), json!(false));
    if let Some(avatar) = &profile.avatar_url {
        doc.insert("icon".into(), image_object(avatar));
    }
    if let Some(header) = &profile.header_url {
        doc.insert("image".into(), image_object(header));
    }
    if !profile.also_known_as.is_empty() {
        doc.insert("alsoKnownAs".into(), json!(profile.also_known_as));
    }
    if !profile.rel_me.is_empty() {
        let links: Vec<Value> = profile
            .rel_me
            .iter()
            .map(|url| {
                json!({
                    "type": "PropertyValue",
                    "name": url,
                    "value": format!(
                        "<a href=\"{}\" rel=\"me noopener noreferrer\" target=\"_blank\">{}</a>",
                        escape_html(url),
                        escape_html(url)
                    ),
                })
            })
            .collect();
        doc.insert("attachment".into(), json!(links));
    }
    if let Some(pem) = &profile.public_key_pem {
        doc.insert(
            "publicKey".into(),
            json!({
                "id": profile.key_id(),
                "owner": actor,
                "publicKeyPem": pem,
            }),
        );
    }
    Value::Object(doc)
}
