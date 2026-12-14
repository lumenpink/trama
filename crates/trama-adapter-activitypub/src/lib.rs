//! Adapter ActivityPub do Trama (ticket #8): leitura e forma de saída.
//!
//! O objeto de post é genérico e independente de origem ou destino — é a
//! decisão que evita o buraco do Hubzilla. Este adapter traduz
//! [`UniversalEntry`] para ActivityStreams 2.0 na borda e nunca deforma o
//! modelo: truncamento por domínio, por exemplo, é política da entrega
//! (#9), não do objeto canônico servido aqui.
//!
//! Escopo: WebFinger, documento do actor, outbox paginada, coleções de
//! seguidoras/seguindo e objetos resolvidos por URL canônica com content
//! negotiation (#8). O ticket #9 soma as peças puras do caminho inverso:
//! destrinchar actor remoto e WebFinger ([`inbound`]), montar o `Accept`
//! de um Follow, e a aritmética de HTTP Signatures draft-cavage
//! ([`signature`]) — montar/verificar string e digest, verificar RSA com
//! a chave pública remota. Rede, banco e a chave privada da operadora
//! continuam fora daqui: transporte é do servidor, assinar é da
//! identidade.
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
mod inbound;
mod object;
mod signature;

pub use actor::{actor_document, ApProfile};
pub use discovery::{
    followers_document, following_document, nodeinfo_discovery, nodeinfo_document, outbox_document,
    outbox_page_document, webfinger_document,
};
pub use inbound::{
    accept_activity, parse_actor_document, reject_activity, value_id, webfinger_self_href,
    RemoteActorDoc,
};
pub use object::{
    delete_activity, entry_activity, entry_object, is_federatable, is_publicly_fetchable,
    tombstone_object, update_activity,
};
pub use signature::{
    base64_encode, build_signing_string, digest_matches, format_http_date, format_signature_header,
    parse_http_date, parse_signature_header, sha256_digest_header, verify_rsa_sha256,
    SignatureHeader, REQUIRED_POST_HEADERS,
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
        // `followers` (SPEC-011): mesmo endereçamento de
        // `federated_only` — a diferença entre as duas é a face web
        // futura, não o ActivityPub.
        Visibility::Followers => {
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
