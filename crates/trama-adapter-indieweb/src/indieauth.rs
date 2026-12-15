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
    format!("{}{}", base_url.trim_end_matches('/'), TOKEN_ENDPOINT_PATH)
}

// ---- Cliente: descoberta e validação (ticket #29, SPEC-013) ---------------
//
// A metade pura da validação do pedido de autorização: quem busca a
// página do cliente é o servidor, com o fetch guardado anti-SSRF;
// aqui só se interpreta o que voltou (headers `Link`, HTML, ou o
// documento JSON de metadata do cliente) e se valida o formato das
// URLs — o mesmo desenho da descoberta de endpoint do webmention.

use scraper::{Html, Selector};
use url::Url;

use crate::webmention::split_link_header;

/// Resolve `href` contra a base. Diferente do `resolve` do
/// webmention (que só aceita http/https porque vai **buscar** o
/// resultado), aqui o resultado é comparado e devolvido ao navegador:
/// esquema próprio de aplicativo nativo é redirect legítimo na spec.
fn resolve_any(base: &Url, href: &str) -> Option<Url> {
    base.join(href.trim()).ok()
}

/// Redirects que o cliente declara para si (spec §4.2.2): valores
/// `rel="redirect_uri"` dos headers `Link` primeiro, depois das tags
/// `<link>`/`<a>` do HTML, resolvidos contra a URL final da página e
/// sem duplicar. É contra esta lista — e só ela — que um
/// `redirect_uri` de outra autoridade é aceito.
pub fn discover_redirect_uris(link_headers: &[String], html: Option<&str>, base: &Url) -> Vec<Url> {
    let mut found: Vec<Url> = Vec::new();
    let mut push = |url: Url| {
        if !found.iter().any(|seen| seen == &url) {
            found.push(url);
        }
    };
    for header in link_headers {
        for part in split_link_header(header) {
            let mut uri = None;
            let mut is_redirect = false;
            for piece in part.split(';') {
                let piece = piece.trim();
                if let Some(rest) = piece.strip_prefix('<') {
                    uri = rest.strip_suffix('>').map(str::to_string);
                } else if let Some(rel) = piece
                    .strip_prefix("rel=")
                    .map(|rel| rel.trim().trim_matches('"'))
                {
                    is_redirect = rel.split_whitespace().any(|token| token == "redirect_uri");
                }
            }
            if is_redirect {
                if let Some(url) = uri.and_then(|uri| resolve_any(base, &uri)) {
                    push(url);
                }
            }
        }
    }
    if let Some(html) = html {
        let doc = Html::parse_document(html);
        let selector = Selector::parse("link[href], a[href]").expect("seletor estático válido");
        for element in doc.select(&selector) {
            let rel = element.attr("rel").unwrap_or_default();
            if rel.split_whitespace().any(|token| token == "redirect_uri") {
                if let Some(url) = element
                    .attr("href")
                    .and_then(|href| resolve_any(base, href))
                {
                    push(url);
                }
            }
        }
    }
    found
}

/// Nome de exibição do cliente no HTML: o `p-name` do `h-app`
/// (microformats2, a forma clássica de um cliente IndieAuth se
/// apresentar), para a tela de consentimento não mostrar só URL crua.
pub fn client_display_name(html: &str) -> Option<String> {
    let doc = Html::parse_document(html);
    let selector = Selector::parse(".h-app .p-name").expect("seletor estático válido");
    let element = doc.select(&selector).next()?;
    let name = element
        .text()
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    (!name.is_empty()).then_some(name)
}

/// Documento de metadata do cliente (Client ID Metadata Document):
/// o JSON que o cliente pode servir na própria URL em vez de uma
/// página HTML. Só os campos que o authorize consome.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ClientMetadata {
    /// O `client_id` que o documento declara para si — o servidor
    /// confere contra a URL buscada antes de acreditar no resto.
    pub client_id: Option<String>,
    pub client_name: Option<String>,
    pub redirect_uris: Vec<String>,
}

/// Interpreta o corpo como documento de metadata do cliente. `None`
/// se não for um objeto JSON — página HTML cai no caminho do HTML.
pub fn parse_client_metadata(body: &str) -> Option<ClientMetadata> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    let object = value.as_object()?;
    let text = |key: &str| {
        object
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
    };
    let redirect_uris = object
        .get("redirect_uris")
        .and_then(serde_json::Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    Some(ClientMetadata {
        client_id: text("client_id"),
        client_name: text("client_name"),
        redirect_uris,
    })
}

/// O `client_id` tem o formato que a spec §3.3 exige? http/https,
/// com caminho, sem fragmento, sem credencial embutida, host nome de
/// domínio ou loopback — IP público como host é recusado (só
/// `127.0.0.1`/`[::1]` passam, para cliente local de desenvolvimento).
pub fn validate_client_id(url: &Url) -> Result<(), String> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err("client_id precisa ser uma URL http/https".to_string());
    }
    if url.fragment().is_some() {
        return Err("client_id não pode ter fragmento".to_string());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("client_id não pode ter credencial embutida".to_string());
    }
    match url.host() {
        Some(url::Host::Domain(_)) => {}
        Some(url::Host::Ipv4(ip)) if ip.octets() == [127, 0, 0, 1] => {}
        Some(url::Host::Ipv6(ip)) if ip.is_loopback() => {}
        _ => {
            return Err(
                "client_id precisa ter host de domínio (ou loopback para desenvolvimento)"
                    .to_string(),
            )
        }
    }
    if let Some(mut segments) = url.path_segments() {
        if segments.any(|segment| segment == "." || segment == "..") {
            return Err("client_id não pode ter segmentos '.' ou '..' no caminho".to_string());
        }
    }
    Ok(())
}

/// Mesma origem para o caso base do redirect (spec §5.2): esquema,
/// host (sem diferenciar caixa) e porta efetiva iguais.
pub fn same_origin(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme()
        && a.host_str().map(str::to_ascii_lowercase) == b.host_str().map(str::to_ascii_lowercase)
        && a.port_or_known_default() == b.port_or_known_default()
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

    #[test]
    fn redirect_declarado_no_link_header_e_no_html() {
        let base = Url::parse("https://cliente.exemplo/app/").unwrap();
        let headers = vec![
            "<https://cliente.exemplo/cb>; rel=\"redirect_uri\", <https://cliente.exemplo/>; rel=\"me\"".to_string(),
        ];
        let html = "<html><head><link rel=\"redirect_uri\" href=\"/voltar\"></head>\
                    <body><a rel=\"redirect_uri\" href=\"https://cliente.exemplo/cb\">dup</a></body></html>";
        let found = discover_redirect_uris(&headers, Some(html), &base);
        let texts: Vec<String> = found.iter().map(Url::to_string).collect();
        assert_eq!(
            texts,
            vec![
                "https://cliente.exemplo/cb".to_string(),
                "https://cliente.exemplo/voltar".to_string(),
            ]
        );
    }

    #[test]
    fn nome_do_cliente_vem_do_h_app() {
        let html = "<div class=\"h-app\"><span class=\"p-name\">  Meu\n Cliente </span></div>";
        assert_eq!(client_display_name(html).as_deref(), Some("Meu Cliente"));
        assert_eq!(client_display_name("<p>sem app</p>"), None);
    }

    #[test]
    fn metadata_do_cliente_em_json() {
        let doc = parse_client_metadata(
            r#"{"client_id":"https://cliente.exemplo/","client_name":"Cliente",
                "redirect_uris":["https://cliente.exemplo/cb"]}"#,
        )
        .expect("documento válido");
        assert_eq!(doc.client_id.as_deref(), Some("https://cliente.exemplo/"));
        assert_eq!(doc.client_name.as_deref(), Some("Cliente"));
        assert_eq!(doc.redirect_uris, vec!["https://cliente.exemplo/cb"]);
        assert!(parse_client_metadata("<html>não é json</html>").is_none());
    }

    #[test]
    fn client_id_no_formato_da_spec() {
        for ok in [
            "https://cliente.exemplo/",
            "https://cliente.exemplo/app",
            "http://127.0.0.1:8080/",
            "http://[::1]:8080/app",
        ] {
            assert!(validate_client_id(&Url::parse(ok).unwrap()).is_ok(), "{ok}");
        }
        for bad in [
            "https://cliente.exemplo/#frag",
            "https://user:pass@cliente.exemplo/",
            "https://93.184.216.34/",
            "ftp://cliente.exemplo/",
        ] {
            assert!(
                validate_client_id(&Url::parse(bad).unwrap()).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn mesma_origem_compara_esquema_host_e_porta() {
        let a = Url::parse("http://127.0.0.1:8080/").unwrap();
        assert!(same_origin(
            &a,
            &Url::parse("http://127.0.0.1:8080/cb").unwrap()
        ));
        assert!(!same_origin(
            &a,
            &Url::parse("http://127.0.0.1:9090/cb").unwrap()
        ));
        assert!(!same_origin(
            &a,
            &Url::parse("https://127.0.0.1:8080/cb").unwrap()
        ));
        let b = Url::parse("https://CLIENTE.exemplo/").unwrap();
        assert!(same_origin(
            &b,
            &Url::parse("https://cliente.exemplo:443/cb").unwrap()
        ));
    }
}
