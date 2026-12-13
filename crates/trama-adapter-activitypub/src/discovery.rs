//! Descoberta e coleções: WebFinger, NodeInfo, outbox e grafo social.
//!
//! Tudo função pura sobre [`ApProfile`] e contagens/atividades que o
//! servidor busca no storage. Paginação da outbox é por número de página
//! (`?page=N`), a forma que o ecossistema consome sem cursor opaco.

use serde_json::{json, Value};

use crate::{context, ApProfile};

/// Documento JRD do WebFinger para `resource`, ou `None` se o recurso não
/// é esta operadora (handle ou domínio diferentes, forma inválida).
/// Aceita `acct:handle@dominio` e a própria URI do actor.
pub fn webfinger_document(profile: &ApProfile, resource: &str) -> Option<Value> {
    let resource = resource.trim();
    let matches = if resource == profile.actor_uri() {
        true
    } else if let Some(acct) = resource.strip_prefix("acct:") {
        match acct.split_once('@') {
            Some((handle, domain)) => {
                handle.eq_ignore_ascii_case(&profile.handle)
                    && domain.eq_ignore_ascii_case(&profile.domain())
            }
            None => false,
        }
    } else {
        false
    };
    if !matches {
        return None;
    }
    Some(json!({
        "subject": profile.acct(),
        "aliases": [
            profile.actor_uri(),
            format!("{}/", profile.base()),
        ],
        "links": [
            {
                "rel": "self",
                "type": "application/activity+json",
                "href": profile.actor_uri(),
            },
            {
                "rel": "http://webfinger.net/rel/profile-page",
                "type": "text/html",
                "href": format!("{}/", profile.base()),
            },
        ],
    }))
}

/// Descoberta NodeInfo (`/.well-known/nodeinfo`): aponta para 2.1 e 2.0.
pub fn nodeinfo_discovery(profile: &ApProfile) -> Value {
    json!({
        "links": [
            {
                "rel": "http://nodeinfo.diaspora.software/ns/schema/2.1",
                "href": format!("{}/nodeinfo/2.1", profile.base()),
            },
            {
                "rel": "http://nodeinfo.diaspora.software/ns/schema/2.0",
                "href": format!("{}/nodeinfo/2.0", profile.base()),
            },
        ],
    })
}

/// Documento NodeInfo 2.1 (o 2.0 servido é o mesmo corpo): software,
/// versão do workspace e contagens honestas de uma instância de uma
/// pessoa só. Sem telemetria de uso além do que a coleção pública já diz.
pub fn nodeinfo_document(
    profile: &ApProfile,
    version: &str,
    local_posts: u64,
    active_halfyear: u64,
) -> Value {
    let _ = profile;
    json!({
        "version": "2.1",
        "software": {
            "name": "trama",
            "version": version,
            "repository": "https://gambi.2lp.in/lumen/trama",
            "homepage": "https://gambi.2lp.in/lumen/trama",
        },
        "protocols": ["activitypub"],
        "services": { "inbound": [], "outbound": [] },
        "openRegistrations": false,
        "usage": {
            "users": {
                "total": 1,
                "activeHalfyear": active_halfyear,
                "activeMonth": active_halfyear,
            },
            "localPosts": local_posts,
            "localComments": 0,
        },
        "metadata": {},
    })
}

/// Raiz da outbox: coleção ordenada com total e ponteiros de página.
/// Só entradas `public`/`unlisted` federáveis entram na contagem e nas
/// páginas — quem filtra é o servidor/storage, aqui é só a forma.
pub fn outbox_document(profile: &ApProfile, total_items: u64) -> Value {
    let outbox = profile.outbox_uri();
    let mut doc = json!({
        "@context": context(),
        "id": outbox,
        "type": "OrderedCollection",
        "totalItems": total_items,
    });
    if total_items > 0 {
        doc["first"] = json!(format!("{outbox}?page=1"));
        doc["last"] = json!(format!("{outbox}?page=last"));
    }
    doc
}

/// Página da outbox com as atividades já traduzidas, mais recentes
/// primeiro (ordem de quem busca). `page` é 1-based; `next`/`prev` só
/// quando existem.
pub fn outbox_page_document(
    profile: &ApProfile,
    activities: Vec<Value>,
    page: u64,
    page_size: u64,
    total_items: u64,
) -> Value {
    let outbox = profile.outbox_uri();
    let total_pages = if page_size == 0 {
        1
    } else {
        total_items.div_ceil(page_size).max(1)
    };
    let mut doc = json!({
        "@context": context(),
        "id": format!("{outbox}?page={page}"),
        "type": "OrderedCollectionPage",
        "partOf": outbox,
        "totalItems": total_items,
        "orderedItems": activities,
    });
    if page < total_pages {
        doc["next"] = json!(format!("{outbox}?page={}", page + 1));
    }
    if page > 1 {
        doc["prev"] = json!(format!("{outbox}?page={}", page - 1));
    }
    doc
}

/// Coleção de seguidoras: só a contagem. A lista em si é grafo social de
/// terceira pessoa e não é exposta (decisão declarada no `lib.rs`).
pub fn followers_document(profile: &ApProfile, total_items: u64) -> Value {
    json!({
        "@context": context(),
        "id": profile.followers_uri(),
        "type": "OrderedCollection",
        "totalItems": total_items,
        "orderedItems": [],
    })
}

/// Coleção de quem a operadora segue: idem, só contagem. Ainda não há
/// tabela de seguindo (seguir remotos entra com o cliente/inbox, #9/#11),
/// então a contagem honesta hoje é a que o servidor passar — zero.
pub fn following_document(profile: &ApProfile, total_items: u64) -> Value {
    json!({
        "@context": context(),
        "id": profile.following_uri(),
        "type": "OrderedCollection",
        "totalItems": total_items,
        "orderedItems": [],
    })
}
