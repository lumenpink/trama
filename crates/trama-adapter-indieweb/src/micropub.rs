//! Descoberta Micropub (ticket #40, SPEC-016): o caminho do
//! endpoint é constante deste adapter e TODAS as superfícies de
//! anúncio consomem daqui — a tag `<link>` do HTML (neste crate),
//! o `Link` header da home e a rota do servidor. É a mesma fonte
//! única dos endpoints IndieAuth (`indieauth.rs`): impossível a
//! home anunciar uma URL e o servidor servir outra.
//!
//! O fluxo do endpoint (criação de note/article) é do servidor;
//! aqui só se anuncia e descreve.

/// Caminho do endpoint Micropub.
pub const MICROPUB_ENDPOINT_PATH: &str = "/micropub";

/// Caminho do media endpoint Micropub (ticket #41, SPEC-017):
/// é para onde o cliente sobe o arquivo antes de referenciá-lo
/// no `photo` da criação.
pub const MICROPUB_MEDIA_ENDPOINT_PATH: &str = "/micropub/media";

/// URL completa do endpoint Micropub para a `base_url` da
/// operadora (sem barra final duplicada, mesma normalização dos
/// anúncios do webmention e do IndieAuth).
pub fn micropub_url(base_url: &str) -> String {
    format!(
        "{}{}",
        base_url.trim_end_matches('/'),
        MICROPUB_ENDPOINT_PATH
    )
}

/// URL completa do media endpoint Micropub para a `base_url`
/// da operadora — é o valor do `media-endpoint` no `q=config`.
pub fn micropub_media_url(base_url: &str) -> String {
    format!(
        "{}{}",
        base_url.trim_end_matches('/'),
        MICROPUB_MEDIA_ENDPOINT_PATH
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_sem_barra_duplicada() {
        assert_eq!(
            micropub_url("https://lumen.pink/"),
            "https://lumen.pink/micropub"
        );
        assert_eq!(
            micropub_url("https://lumen.pink"),
            "https://lumen.pink/micropub"
        );
    }

    #[test]
    fn media_url_sem_barra_duplicada() {
        assert_eq!(
            micropub_media_url("https://lumen.pink/"),
            "https://lumen.pink/micropub/media"
        );
        assert_eq!(
            micropub_media_url("https://lumen.pink"),
            "https://lumen.pink/micropub/media"
        );
    }
}
