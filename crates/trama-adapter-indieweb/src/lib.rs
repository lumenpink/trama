//! Adapter IndieWeb do Trama (ticket #6): a casa do post.
//!
//! O objeto de post é genérico e independente de origem ou destino — é a
//! decisão que evita o buraco do Hubzilla, onde o modelo interno era
//! acoplado a ator/canal e cada protocolo deformava o centro. Este adapter
//! traduz [`UniversalEntry`] para HTML com microformats2 na saída e
//! parseia a menção recebida de volta para tipos genéricos; nunca
//! deforma o modelo, nunca grava nada de volta nele.
//!
//! Regras que este crate garante:
//!
//! - Reação agregada é `u-comment h-cite`, nunca `h-entry` raiz: parser
//!   externo não pode confundir comentário de terceiro com publicação da
//!   operadora (anti-loop, ADR-004).
//! - Tudo que vem de terceiro (nome, handle, conteúdo de reação) é escapado
//!   ou sanitizado por allowlist antes de ir para a página.
//! - Visibilidade é respeitada na renderização: `private` e
//!   `federated_only` não têm página pública; `unlisted` tem página, mas
//!   fica fora do stream e dos feeds.
//! - Markdown vira HTML pelo Joaju embutido (exceção ao desacoplamento,
//!   ADR-006), atrás da fronteira [`MarkdownRenderer`], e a saída passa por
//!   sanitização mesmo sendo conteúdo da própria operadora: o Markdown pode
//!   citar HTML de terceiro e o Joaju deixa HTML cru passar.

mod feeds;
mod indieauth;
mod markdown;
mod micropub;
mod render;
mod webmention;

pub use feeds::{atom_feed, json_feed};
pub use indieauth::{
    authorization_endpoint_url, client_display_name, discover_redirect_uris, parse_client_metadata,
    same_origin, token_endpoint_url, validate_client_id, ClientMetadata,
    AUTHORIZATION_ENDPOINT_PATH, TOKEN_ENDPOINT_PATH,
};
pub use markdown::{sanitize_html, JoajuRenderer, MarkdownRenderer, RenderError};
pub use micropub::{
    micropub_media_url, micropub_url, MICROPUB_ENDPOINT_PATH, MICROPUB_MEDIA_ENDPOINT_PATH,
};
pub use render::{
    entry_collection, entry_path, is_listable, is_publicly_renderable, render_entry_fragment,
    render_entry_page, render_home, render_reactions, OperatorProfile,
};

pub use webmention::{
    authority_of, discover_endpoint, is_public_ip, outbound_targets, parse_mention,
    urls_equivalent, validate_fetch_url, GuardError, MentionData, MAX_REACTION_CONTENT_CHARS,
};
