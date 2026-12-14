//! Descoberta IndieAuth (ticket #28, SPEC-012): os caminhos dos
//! endpoints de autorização e de token são constantes deste adapter
//! e TODAS as superfícies de anúncio consomem daqui — tags `<link>`
//! do HTML (neste crate), `Link` header da home e metadata RFC 8414
//! (no servidor). Uma fonte só: é impossível a home anunciar uma URL
//! e a metadata declarar outra.
//!
//! Os fluxos dos endpoints são dos tickets #29 (autorização) e #30
//! (token); aqui só se anuncia e descreve.

/// Caminho do authorization endpoint IndieAuth.
pub const AUTHORIZATION_ENDPOINT_PATH: &str = "/auth/authorize";

/// Caminho do token endpoint IndieAuth.
pub const TOKEN_ENDPOINT_PATH: &str = "/auth/token";

/// URL completa do authorization endpoint para a `base_url` da
/// operadora (sem barra final duplicada, mesma normalização do
/// anúncio do webmention).
pub fn authorization_endpoint_url(base_url: &str) -> String {
    format!(
        "{}{}",
        base_url.trim_end_matches('/'),
        AUTHORIZATION_ENDPOINT_PATH
    )
}

/// URL completa do token endpoint para a `base_url` da operadora.
pub fn token_endpoint_url(base_url: &str) -> String {
    format!(
        "{}{}",
        base_url.trim_end_matches('/'),
        TOKEN_ENDPOINT_PATH
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_sem_barra_duplicada() {
        assert_eq!(
            authorization_endpoint_url("https://lumen.pink/"),
            "https://lumen.pink/auth/authorize"
        );
        assert_eq!(
            token_endpoint_url("https://lumen.pink"),
            "https://lumen.pink/auth/token"
        );
    }
}
