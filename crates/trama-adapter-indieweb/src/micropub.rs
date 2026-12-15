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
}
