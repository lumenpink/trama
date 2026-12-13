//! Adapter IndieWeb do Trama (ticket #6): a casa do post.
//!
//! O objeto de post é genérico e independente de origem ou destino — é a
//! decisão que evita o buraco do Hubzilla, onde o modelo interno era
//! acoplado a ator/canal e cada protocolo deformava o centro. Este adapter
//! só traduz [`UniversalEntry`] para HTML com microformats2 na saída; nunca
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
mod markdown;
mod render;

pub use feeds::{atom_feed, json_feed};
pub use markdown::{sanitize_html, JoajuRenderer, MarkdownRenderer, RenderError};
pub use render::{
    entry_collection, entry_path, is_listable, is_publicly_renderable, render_entry_fragment,
    render_entry_page, render_home, render_reactions, OperatorProfile,
};
