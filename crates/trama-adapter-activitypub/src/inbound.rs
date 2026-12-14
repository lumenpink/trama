//! Peças puras do caminho de entrada (ticket #9): destrinchar documento
//! de actor remoto, WebFinger e a forma do `Accept` — sem rede, sem
//! banco. Quem busca, verifica assinatura e grava é o servidor; aqui só
//! se traduz JSON de terceiro para estrutura conferível, e terceiro é
//! sempre suspeito: campo ausente vira `None`, nunca invenção.

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::{context, ApProfile};

/// Documento de actor remoto já destrinchado: o mínimo para verificar
/// assinatura, exibir autoria e entregar (ADR-004: nada de grafo remoto).
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteActorDoc {
    pub id: String,
    /// `Person`, `Service`, `Group`, ... como veio.
    pub kind: String,
    pub preferred_username: Option<String>,
    pub name: Option<String>,
    pub inbox: String,
    pub shared_inbox: Option<String>,
    pub public_key_pem: String,
    pub public_key_id: Option<String>,
    /// URL de perfil legível (`url` do documento), quando difere do id.
    pub url: Option<String>,
    pub icon_url: Option<String>,
}

fn text(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

/// Id de um campo que pode vir como string ou como objeto com `id`
/// (`object` de atividade, `inReplyTo`, `actor` embutido...).
pub fn value_id(value: &Value) -> Option<String> {
    match value {
        Value::String(text) if !text.trim().is_empty() => Some(text.trim().to_string()),
        Value::Object(_) => text(value, "id"),
        _ => None,
    }
}

/// Destrincha o documento do actor. Sem `id`, sem `inbox` ou sem
/// `publicKey.publicKeyPem` não há actor verificável: `None`.
pub fn parse_actor_document(document: &Value) -> Option<RemoteActorDoc> {
    let id = text(document, "id")?;
    let inbox = text(document, "inbox")?;
    let public_key = document.get("publicKey")?;
    let public_key_pem = text(public_key, "publicKeyPem")?;
    // A chave precisa pertencer ao actor do documento: PEM de terceiro
    // colado num documento alheio não verifica nada por ninguém.
    if let Some(owner) = text(public_key, "owner") {
        if owner != id {
            return None;
        }
    }
    let icon_url = document
        .get("icon")
        .and_then(|icon| text(icon, "url"))
        .or_else(|| {
            document
                .get("icon")
                .and_then(Value::as_str)
                .map(str::to_string)
        });
    Some(RemoteActorDoc {
        id,
        kind: text(document, "type").unwrap_or_else(|| "Person".to_string()),
        preferred_username: text(document, "preferredUsername"),
        name: text(document, "name"),
        inbox,
        shared_inbox: document
            .get("endpoints")
            .and_then(|endpoints| text(endpoints, "sharedInbox")),
        public_key_pem,
        public_key_id: text(public_key, "id"),
        url: text(document, "url"),
        icon_url,
    })
}

impl RemoteActorDoc {
    /// `@usuario@dominio` a partir de `preferredUsername` e do host do
    /// `id` do actor — o handle exibível, nunca chave de identidade (a
    /// chave é o `id`, que não colide entre instâncias).
    pub fn handle(&self) -> Option<String> {
        let username = self.preferred_username.as_ref()?;
        let host = self
            .id
            .split("://")
            .nth(1)?
            .split('/')
            .next()?
            .split('@')
            .next_back()?
            .split(':')
            .next()?;
        if host.is_empty() {
            return None;
        }
        Some(format!("@{username}@{host}"))
    }
}

/// Atividade `Reject` de um `Follow` pendente recusado pela operadora
/// (SPEC-011): a mesma forma do `Accept` — objeto é o `Follow` como
/// recebido, id determinístico derivado dele, em namespace próprio
/// para um `Reject` nunca colidir com o `Accept` do mesmo `Follow`.
pub fn reject_activity(profile: &ApProfile, follow_activity: &Value) -> Option<Value> {
    let follow_id = text(follow_activity, "id")?;
    let digest = Sha256::digest(follow_id.as_bytes());
    let short: String = digest
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Some(json!({
        "@context": context(),
        "id": format!("{}/ap/rejects/{short}", profile.base()),
        "type": "Reject",
        "actor": profile.actor_uri(),
        "object": follow_activity,
    }))
}

/// O `href` do link `rel="self"` ActivityPub de uma resposta WebFinger.
pub fn webfinger_self_href(document: &Value) -> Option<String> {
    let links = document.get("links")?.as_array()?;
    links.iter().find_map(|link| {
        let rel = link.get("rel").and_then(Value::as_str)?;
        let kind = link.get("type").and_then(Value::as_str).unwrap_or("");
        if rel == "self"
            && (kind.contains("activity+json") || kind.contains("ld+json") || kind.is_empty())
        {
            link.get("href").and_then(Value::as_str).map(str::to_string)
        } else {
            None
        }
    })
}

/// Atividade `Accept` de um `Follow`, na forma que o Fediverso espera:
/// o objeto é a atividade de Follow **como recebida** (embutida inteira),
/// e o id é derivado do id dela — determinístico, então reenviar o mesmo
/// Accept é a mesma atividade, não uma segunda aceitação.
pub fn accept_activity(profile: &ApProfile, follow_activity: &Value) -> Option<Value> {
    let follow_id = text(follow_activity, "id")?;
    let digest = Sha256::digest(follow_id.as_bytes());
    let short: String = digest
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Some(json!({
        "@context": context(),
        "id": format!("{}/ap/accepts/{short}", profile.base()),
        "type": "Accept",
        "actor": profile.actor_uri(),
        "object": follow_activity,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn actor_doc() -> Value {
        json!({
            "id": "https://mastodon.exemplo/users/maria",
            "type": "Person",
            "preferredUsername": "maria",
            "name": "Maria",
            "url": "https://mastodon.exemplo/@maria",
            "inbox": "https://mastodon.exemplo/users/maria/inbox",
            "endpoints": { "sharedInbox": "https://mastodon.exemplo/inbox" },
            "icon": { "type": "Image", "url": "https://mastodon.exemplo/avatar.png" },
            "publicKey": {
                "id": "https://mastodon.exemplo/users/maria#main-key",
                "owner": "https://mastodon.exemplo/users/maria",
                "publicKeyPem": "-----BEGIN PUBLIC KEY-----\nx\n-----END PUBLIC KEY-----"
            }
        })
    }

    #[test]
    fn actor_valido_destrincha_e_deriva_handle() {
        let doc = parse_actor_document(&actor_doc()).unwrap();
        assert_eq!(doc.inbox, "https://mastodon.exemplo/users/maria/inbox");
        assert_eq!(
            doc.shared_inbox.as_deref(),
            Some("https://mastodon.exemplo/inbox")
        );
        assert_eq!(doc.handle().as_deref(), Some("@maria@mastodon.exemplo"));
        assert_eq!(
            doc.icon_url.as_deref(),
            Some("https://mastodon.exemplo/avatar.png")
        );
    }

    #[test]
    fn actor_sem_chave_ou_com_dono_trocado_eh_recusado() {
        let mut sem_chave = actor_doc();
        sem_chave.as_object_mut().unwrap().remove("publicKey");
        assert!(parse_actor_document(&sem_chave).is_none());

        let mut dono_trocado = actor_doc();
        dono_trocado["publicKey"]["owner"] = json!("https://outra.exemplo/users/eve");
        assert!(parse_actor_document(&dono_trocado).is_none());
    }

    #[test]
    fn webfinger_e_value_id() {
        let jrd = json!({
            "subject": "acct:maria@mastodon.exemplo",
            "links": [
                { "rel": "http://webfinger.net/rel/profile-page", "type": "text/html",
                  "href": "https://mastodon.exemplo/@maria" },
                { "rel": "self", "type": "application/activity+json",
                  "href": "https://mastodon.exemplo/users/maria" }
            ]
        });
        assert_eq!(
            webfinger_self_href(&jrd).as_deref(),
            Some("https://mastodon.exemplo/users/maria")
        );
        assert_eq!(
            value_id(&json!({"id": "https://x.exemplo/1"})).as_deref(),
            Some("https://x.exemplo/1")
        );
        assert_eq!(
            value_id(&json!("https://x.exemplo/1")).as_deref(),
            Some("https://x.exemplo/1")
        );
        assert_eq!(value_id(&json!(42)), None);
    }

    #[test]
    fn accept_deriva_id_do_follow_e_embute_o_objeto() {
        let profile = ApProfile {
            base_url: "https://lumen.pink".to_string(),
            ..Default::default()
        };
        let follow = json!({
            "id": "https://mastodon.exemplo/activities/123",
            "type": "Follow",
            "actor": "https://mastodon.exemplo/users/maria",
            "object": "https://lumen.pink/ap/actor"
        });
        let accept = accept_activity(&profile, &follow).unwrap();
        assert_eq!(accept["type"], "Accept");
        assert_eq!(accept["object"], follow);
        assert!(accept["id"]
            .as_str()
            .unwrap()
            .starts_with("https://lumen.pink/ap/accepts/"));
        // Determinístico: mesmo Follow, mesmo Accept.
        assert_eq!(accept, accept_activity(&profile, &follow).unwrap());
        assert!(accept_activity(&profile, &json!({"type": "Follow"})).is_none());
    }

    #[test]
    fn reject_embute_o_follow_e_nao_colide_com_o_accept() {
        let profile = ApProfile {
            base_url: "https://lumen.pink".to_string(),
            ..Default::default()
        };
        let follow = json!({
            "id": "https://mastodon.exemplo/activities/123",
            "type": "Follow",
            "actor": "https://mastodon.exemplo/users/maria",
            "object": "https://lumen.pink/ap/actor"
        });
        let reject = reject_activity(&profile, &follow).unwrap();
        assert_eq!(reject["type"], "Reject");
        assert_eq!(reject["object"], follow);
        assert!(reject["id"]
            .as_str()
            .unwrap()
            .starts_with("https://lumen.pink/ap/rejects/"));
        // Mesmo Follow: ids de Accept e Reject nunca colidem.
        assert_ne!(
            reject["id"],
            accept_activity(&profile, &follow).unwrap()["id"]
        );
        assert_eq!(reject, reject_activity(&profile, &follow).unwrap());
    }
}
