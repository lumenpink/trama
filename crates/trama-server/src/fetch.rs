//! Fetch HTTP com anti-SSRF de verdade (ticket #7, ADR-004).
//!
//! A sequência por salto (redirect incluso, cada um revalidado do zero):
//!
//! 1. URL validada pelo adapter: só http/https, sem credencial, sem host
//!    local por nome, IP literal só público.
//! 2. DNS resolvido aqui, e **todos** os IPs retornados precisam ser
//!    públicos — um nome que resolve para um IP bom e um ruim é recusado
//!    inteiro, porque o cliente poderia escolher o ruim.
//! 3. Conexão pinada no IP validado via `resolve()` do reqwest: o nome vai
//!    no `Host` e no SNI, mas quem decide o endereço somos nós. Entre
//!    validar e conectar não há segunda resolução, logo não há janela para
//!    DNS rebinding.
//! 4. Proxy de ambiente desligado: com proxy, quem conecta é o proxy e todo
//!    o pinning acima vira enfeite.
//! 5. Redirect manual (máx. 5), timeout total, teto de corpo lido em
//!    streaming — corpo gigante é cortado no teto, não depois de baixar.
//!
//! A única brecha é [`GuardedFetcher::for_tests`], que aceita uma allowlist
//! exata de `SocketAddr` (host+porta) para o servidor de fixture local dos
//! testes. Produção usa [`GuardedFetcher::new`], allowlist vazia, e nenhum
//! caminho de configuração liga a brecha.

use std::collections::HashSet;
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use trama_adapter_indieweb::{is_public_ip, validate_fetch_url, GuardError};
use url::Url;

/// Limite de download da source (ADR-004: 512 KB).
pub const MAX_SOURCE_BYTES: usize = 512 * 1024;
const MAX_REDIRECTS: usize = 5;
const TIMEOUT: Duration = Duration::from_secs(10);
const USER_AGENT: &str = "Trama/0.1 (+https://gambi.2lp.in/lumen/trama)";

/// Resposta de um fetch já validado.
#[derive(Debug, Clone)]
pub struct FetchResponse {
    pub status: u16,
    /// URL final, depois dos redirects. É contra ela que href relativo da
    /// página resolve.
    pub final_url: Url,
    /// Cabeçalhos em minúsculas, na ordem recebida.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl FetchResponse {
    pub fn header_values(&self, name: &str) -> Vec<String> {
        self.headers
            .iter()
            .filter(|(key, _)| key == name)
            .map(|(_, value)| value.clone())
            .collect()
    }

    pub fn content_type(&self) -> Option<String> {
        self.header_values("content-type")
            .into_iter()
            .next()
            .map(|value| {
                value
                    .split(';')
                    .next()
                    .unwrap_or_default()
                    .trim()
                    .to_ascii_lowercase()
            })
    }

    /// Corpo como texto (UTF-8 com substituição: página quebrada vira
    /// menção genérica ou nada, nunca erro fatal do worker).
    pub fn body_text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// Falha de fetch, classificada para a fila decidir retry ou morte.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchError {
    /// Anti-SSRF barrou: nunca tentar de novo do mesmo jeito.
    Blocked(String),
    /// Corpo passou do teto.
    TooLarge,
    /// Redirects demais ou loop.
    TooManyRedirects,
    /// Rede/DNS/TLS/timeout: pode ser transitório, vale retry.
    Network(String),
}

impl FetchError {
    /// Vale tentar de novo mais tarde?
    pub fn is_retryable(&self) -> bool {
        matches!(self, FetchError::Network(_))
    }
}

impl std::fmt::Display for FetchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FetchError::Blocked(why) => write!(f, "bloqueado pelo anti-SSRF: {why}"),
            FetchError::TooLarge => write!(f, "corpo maior que o teto"),
            FetchError::TooManyRedirects => write!(f, "redirects demais"),
            FetchError::Network(why) => write!(f, "rede: {why}"),
        }
    }
}

impl std::error::Error for FetchError {}

impl From<GuardError> for FetchError {
    fn from(error: GuardError) -> Self {
        FetchError::Blocked(error.to_string())
    }
}

/// Resolução DNS injetável: produção usa o resolvedor do sistema via tokio;
/// teste injeta respostas envenenadas para provar a validação de todos os
/// IPs e o pinning.
pub trait DnsResolver: Send + Sync {
    fn resolve<'a>(
        &'a self,
        host: &'a str,
        port: u16,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<IpAddr>, FetchError>> + Send + 'a>>;
}

/// Resolvedor padrão (getaddrinfo do sistema, via tokio).
#[derive(Debug, Default)]
pub struct SystemResolver;

impl DnsResolver for SystemResolver {
    fn resolve<'a>(
        &'a self,
        host: &'a str,
        port: u16,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<IpAddr>, FetchError>> + Send + 'a>> {
        Box::pin(async move {
            let addrs = tokio::net::lookup_host((host, port))
                .await
                .map_err(|error| FetchError::Network(format!("DNS de {host}: {error}")))?;
            Ok(addrs.map(|addr| addr.ip()).collect())
        })
    }
}

/// Cliente HTTP guardado. Clone barato para ir ao worker.
#[derive(Clone)]
pub struct GuardedFetcher {
    resolver: Arc<dyn DnsResolver>,
    /// Só teste: endereços exatos (IP+porta) aceitos mesmo não públicos.
    test_allowlist: HashSet<SocketAddr>,
    timeout: Duration,
    max_bytes: usize,
}

impl GuardedFetcher {
    /// Produção: nenhum IP não público, sem exceção configurável.
    pub fn new() -> Self {
        Self {
            resolver: Arc::new(SystemResolver),
            test_allowlist: HashSet::new(),
            timeout: TIMEOUT,
            max_bytes: MAX_SOURCE_BYTES,
        }
    }

    /// Teste: allowlist exata do servidor de fixture local. Redirect ou DNS
    /// para qualquer outro endereço privado continua bloqueado — é assim
    /// que o teste prova o bloqueio sem desligar a guarda.
    pub fn for_tests(allowlist: impl IntoIterator<Item = SocketAddr>) -> Self {
        Self {
            test_allowlist: allowlist.into_iter().collect(),
            ..Self::new()
        }
    }

    /// Teste com resolvedor injetado (DNS envenenado, pinning).
    pub fn with_resolver(
        resolver: Arc<dyn DnsResolver>,
        allowlist: impl IntoIterator<Item = SocketAddr>,
    ) -> Self {
        Self {
            resolver,
            test_allowlist: allowlist.into_iter().collect(),
            timeout: TIMEOUT,
            max_bytes: MAX_SOURCE_BYTES,
        }
    }

    /// A URL passaria na guarda (considerando a allowlist de teste)?
    /// Para validar endpoint descoberto antes do POST.
    pub fn url_allowed(&self, url: &Url) -> bool {
        let literal_allowed = match url.host() {
            Some(url::Host::Ipv4(ip)) => self.ip_allowed(IpAddr::V4(ip), port_of(url)),
            Some(url::Host::Ipv6(ip)) => self.ip_allowed(IpAddr::V6(ip), port_of(url)),
            _ => false,
        };
        literal_allowed || validate_fetch_url(url).is_ok()
    }

    fn ip_allowed(&self, ip: IpAddr, port: u16) -> bool {
        is_public_ip(ip) || self.test_allowlist.contains(&SocketAddr::new(ip, port))
    }

    /// GET guardado, seguindo redirects revalidados.
    pub async fn get(&self, url: &Url) -> Result<FetchResponse, FetchError> {
        self.request("GET", url, None, &[], None).await
    }

    /// GET guardado com `Accept` próprio — documento de actor remoto e
    /// WebFinger pedem JSON, não a página HTML do perfil (ticket #9).
    pub async fn get_accept(&self, url: &Url, accept: &str) -> Result<FetchResponse, FetchError> {
        self.request("GET", url, None, &[], Some(accept.to_string()))
            .await
    }

    /// GET guardado com cabeçalhos extras — é o fetch **assinado** do
    /// ActivityPub (authorized fetch): instância em modo seguro responde
    /// 401 ao GET anônimo e aceita o assinado com a chave da operadora.
    pub async fn get_with_headers(
        &self,
        url: &Url,
        accept: &str,
        headers: &[(String, String)],
    ) -> Result<FetchResponse, FetchError> {
        self.request("GET", url, None, headers, Some(accept.to_string()))
            .await
    }

    /// POST form-encoded guardado (envio de webmention). Redirect é
    /// seguido reenviando o POST, revalidando cada salto: endpoint que
    /// mudou de endereço continua recebendo, endpoint que redireciona para
    /// a rede interna é barrado.
    pub async fn post_form(
        &self,
        url: &Url,
        form: &[(&str, &str)],
    ) -> Result<FetchResponse, FetchError> {
        let body = form
            .iter()
            .map(|(key, value)| format!("{}={}", percent_encode(key), percent_encode(value)))
            .collect::<Vec<_>>()
            .join("&");
        self.request(
            "POST",
            url,
            Some((body.into_bytes(), "application/x-www-form-urlencoded")),
            &[],
            None,
        )
        .await
    }

    /// POST de atividade ActivityPub assinada (ticket #9): corpo exato,
    /// cabeçalhos de assinatura de quem chama, e **sem seguir redirect** —
    /// a assinatura cobre `(request-target)` deste caminho; um 3xx de
    /// inbox é resposta definitiva para a fila classificar, não um salto
    /// para re-assinar às cegas.
    pub async fn post_activity(
        &self,
        url: &Url,
        body: &[u8],
        headers: &[(String, String)],
    ) -> Result<FetchResponse, FetchError> {
        self.request_once(
            "POST",
            url,
            Some((body.to_vec(), "application/activity+json")),
            headers,
            Some("application/activity+json"),
        )
        .await
    }

    async fn request(
        &self,
        method: &str,
        url: &Url,
        body: Option<(Vec<u8>, &'static str)>,
        headers: &[(String, String)],
        accept: Option<String>,
    ) -> Result<FetchResponse, FetchError> {
        let mut current = url.clone();
        for hop in 0..=MAX_REDIRECTS {
            let response = self
                .request_once(method, &current, body.clone(), headers, accept.as_deref())
                .await?;
            let redirect = matches!(response.status, 301 | 302 | 303 | 307 | 308)
                .then(|| response.header_values("location").into_iter().next())
                .flatten();
            match redirect {
                Some(location) if hop < MAX_REDIRECTS => {
                    current = current.join(&location).map_err(|_| {
                        FetchError::Blocked(format!("redirect inválido: {location}"))
                    })?;
                    // O próximo salto revalida tudo: esquema, host, DNS, IP.
                }
                Some(_) => return Err(FetchError::TooManyRedirects),
                None => return Ok(response),
            }
        }
        Err(FetchError::TooManyRedirects)
    }

    async fn request_once(
        &self,
        method: &str,
        url: &Url,
        body: Option<(Vec<u8>, &str)>,
        extra_headers: &[(String, String)],
        accept: Option<&str>,
    ) -> Result<FetchResponse, FetchError> {
        // Allowlist de teste também dispensa a recusa de host local por
        // nome/IP literal — mas só para o endereço exato dela.
        let literal_allowed = match url.host() {
            Some(url::Host::Ipv4(ip)) => self.ip_allowed(IpAddr::V4(ip), port_of(url)),
            Some(url::Host::Ipv6(ip)) => self.ip_allowed(IpAddr::V6(ip), port_of(url)),
            _ => false,
        };
        if !literal_allowed {
            validate_fetch_url(url)?;
        }
        let host = url
            .host_str()
            .ok_or_else(|| FetchError::Blocked("URL sem host".to_string()))?
            .to_string();
        let port = port_of(url);

        // Resolve e valida TODOS os IPs; pina o primeiro.
        let pinned: Option<SocketAddr> = match url.host() {
            Some(url::Host::Ipv4(_)) | Some(url::Host::Ipv6(_)) => None,
            _ => {
                let ips = self.resolver.resolve(&host, port).await?;
                if ips.is_empty() {
                    return Err(FetchError::Network(format!("DNS sem resposta: {host}")));
                }
                for ip in &ips {
                    if !self.ip_allowed(*ip, port) {
                        return Err(FetchError::Blocked(format!(
                            "{host} resolve para IP não público {ip}"
                        )));
                    }
                }
                Some(SocketAddr::new(ips[0], port))
            }
        };

        let mut builder = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(self.timeout)
            .user_agent(USER_AGENT);
        if let Some(addr) = pinned {
            // Pinning: o reqwest conecta neste endereço, com Host/SNI do
            // nome original. Sem segunda resolução, sem rebinding.
            builder = builder.resolve(&host, addr);
        }
        let client = builder
            .build()
            .map_err(|error| FetchError::Network(error.to_string()))?;

        let mut request = match method {
            "POST" => client.post(url.clone()),
            _ => client.get(url.clone()),
        };
        request = request.header(
            reqwest::header::ACCEPT,
            accept.unwrap_or("text/html,application/xhtml+xml"),
        );
        for (name, value) in extra_headers {
            request = request.header(name.as_str(), value.as_str());
        }
        if let Some((body, content_type)) = body {
            request = request
                .header(reqwest::header::CONTENT_TYPE, content_type)
                .body(body);
        }
        let mut response = request
            .send()
            .await
            .map_err(|error| FetchError::Network(error.to_string()))?;

        let status = response.status().as_u16();
        let headers = response
            .headers()
            .iter()
            .map(|(name, value)| {
                (
                    name.as_str().to_ascii_lowercase(),
                    value.to_str().unwrap_or_default().to_string(),
                )
            })
            .collect();
        // Corpo em streaming com teto: corta ao passar, sem baixar o resto.
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|error| FetchError::Network(error.to_string()))?
        {
            if body.len() + chunk.len() > self.max_bytes {
                return Err(FetchError::TooLarge);
            }
            body.extend_from_slice(&chunk);
        }
        Ok(FetchResponse {
            status,
            final_url: url.clone(),
            headers,
            body,
        })
    }
}

impl Default for GuardedFetcher {
    fn default() -> Self {
        Self::new()
    }
}

fn port_of(url: &Url) -> u16 {
    url.port_or_known_default().unwrap_or(443)
}

/// Percent-encoding de formulário (RFC 3986, espaço como %20).
fn percent_encode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FixedResolver(Vec<IpAddr>);

    impl DnsResolver for FixedResolver {
        fn resolve<'a>(
            &'a self,
            _host: &'a str,
            _port: u16,
        ) -> Pin<Box<dyn Future<Output = Result<Vec<IpAddr>, FetchError>> + Send + 'a>> {
            let ips = self.0.clone();
            Box::pin(async move { Ok(ips) })
        }
    }

    #[tokio::test]
    async fn dns_misto_com_ip_privado_eh_recusado_inteiro() {
        // Nome público resolvendo para um IP bom e um ruim: recusar tudo,
        // porque o cliente poderia escolher o ruim.
        let fetcher = GuardedFetcher::with_resolver(
            Arc::new(FixedResolver(vec![
                "93.184.216.34".parse().unwrap(),
                "10.0.0.1".parse().unwrap(),
            ])),
            [],
        );
        let result = fetcher
            .get(&Url::parse("http://maria.exemplo/posts/1").unwrap())
            .await;
        assert!(matches!(result, Err(FetchError::Blocked(_))), "{result:?}");
    }

    #[tokio::test]
    async fn dns_rebinding_para_loopback_eh_barrado() {
        let fetcher = GuardedFetcher::with_resolver(
            Arc::new(FixedResolver(vec!["127.0.0.1".parse().unwrap()])),
            [],
        );
        let result = fetcher
            .get(&Url::parse("http://maria.exemplo/admin").unwrap())
            .await;
        assert!(matches!(result, Err(FetchError::Blocked(_))), "{result:?}");
    }
}
