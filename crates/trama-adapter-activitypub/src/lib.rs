//! Adapter ActivityPub do Trama (ticket #8): leitura e forma de saída.
//!
//! O objeto de post é genérico e independente de origem ou destino — é a
//! decisão que evita o buraco do Hubzilla. Este adapter traduz
//! [`UniversalEntry`] para ActivityStreams 2.0 na borda e nunca deforma o
//! modelo: truncamento por domínio, por exemplo, é política da entrega
//! (#9), não do objeto canônico servido aqui.
//!
//! Escopo desta fatia: WebFinger, documento do actor, outbox paginada,
//! coleções de seguidoras/seguindo e objetos resolvidos por URL canônica
//! com content negotiation. Inbox, seguidoras entrando, assinaturas HTTP e
//! entrega são o ticket #9 — as atividades `Create`/`Update`/`Delete`/
//! `Like`/`Announce` já nascem na forma final aqui, testadas, para a
//! entrega só transportar.
//!
//! Decisões de tradução declaradas (para a Lumen validar):
//!
//! - `bookmark` não tem equivalente ActivityPub e **não federa**: nem
//!   atividade, nem objeto. Inventar extensão silenciosa ou achatar em
//!   `Like`/`Note` deformaria a semântica; a página canônica IndieWeb
//!   continua existindo. Se um dia houver vocabulário real (FEP), entra
//!   como decisão nova.
//! - `private` não federa e não é servido; `federated_only` traduz como
//!   endereçamento só para seguidoras, mas o objeto **não** é servido sem
//!   autenticação (fetch assinado é assunto do #9): URL conhecida não pode
//!   virar vazamento de post só-para-seguidoras.
//! - Lista de seguidoras/seguindo expõe só `totalItems`, nunca os itens:
//!   grafo social de terceira pessoa não é vitrine. Quem segue a operadora
//!   não consentiu em aparecer numa lista pública raspável.
//! - `manuallyApprovesFollowers` nasce `false` (configurável no perfil):
//!   moderação desde a saída é blocklist + visibilidade; aprovação manual
//!   sem fila de aprovação no cliente (#11) só travaria a primeira
//!   federação real. Ligar depois é um campo, não uma migração.
//! - `alsoKnownAs` só carrega URIs de actor declaradas como tal
//!   (semântica de migração); contas vinculadas `rel_me` vão como
//!   `attachment` PropertyValue, que é o formato de link verificado que o
//!   Fediverso entende.

mod actor;
mod discovery;
mod object;

pub use actor::{actor_document, ApProfile};
pub use discovery::{
    followers_document, following_document, nodeinfo_discovery, nodeinfo_document, outbox_document,
    outbox_page_document, webfinger_document,
};
pub use object::{
    delete_activity, entry_activity, entry_object, is_federatable, is_publicly_fetchable,
    tombstone_object, update_activity,
};

use serde_json::{json, Value};
use trama_core::{UniversalEntry, Visibility};

/// `@context` servido em todo documento ActivityPub. Inclui o vocabulário
/// `toot` (Mastodon) para `discoverable`/`indexable` e os termos de perfil
/// que o ecossistema espera, sem inventar extensão própria.
pub(crate) fn context() -> Value {
    json!([
        "https://www.w3.org/ns/activitystreams",
        "https://w3id.org/security/v1",
        {
            "toot": "http://joinmastodon.org/ns#",
            "schema": "http://schema.org#",
            "PropertyValue": "schema:PropertyValue",
            "value": "schema:value",
            "discoverable": "toot:discoverable",
            "indexable": "toot:indexable",
            "manuallyApprovesFollowers": "as:manuallyApprovesFollowers",
            "blurhash": "toot:blurhash",
            "sensitive": "as:sensitive"
        }
    ])
}

/// Endereçamento `to`/`cc` por visibilidade (SPEC-006, seção 4), com
/// `federated_only` como só-seguidoras. `private` devolve `None`: não
/// federa, e quem chama não monta atividade nenhuma.
pub(crate) fn addressing(
    profile: &ApProfile,
    entry: &UniversalEntry,
) -> Option<(Vec<String>, Vec<String>)> {
    const PUBLIC: &str = "https://www.w3.org/ns/activitystreams#Public";
    let followers = profile.followers_uri();
    let mut extra_to = Vec::new();
    if let Some(group) = &entry.interaction.community_group {
        extra_to.push(group.clone());
    }
    match entry.visibility {
        Visibility::Public => {
            let mut to = vec![PUBLIC.to_string()];
            to.extend(extra_to);
            Some((to, vec![followers]))
        }
        Visibility::Unlisted => {
            let mut to = vec![followers];
            to.extend(extra_to);
            Some((to, vec![PUBLIC.to_string()]))
        }
        Visibility::FederatedOnly => {
            let mut to = vec![followers];
            to.extend(extra_to);
            Some((to, Vec::new()))
        }
        Visibility::Private => None,
    }
}

/// Escapa texto puro para embutir em HTML (resumo do actor, links de perfil).
pub(crate) fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
    out
}
