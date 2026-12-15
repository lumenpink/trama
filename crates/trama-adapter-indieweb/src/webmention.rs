//! Webmention: a parte pura do adapter (ticket #7).
//!
//! Aqui mora tudo que não faz rede: parse mf2 da página que mencionou,
//! descoberta de endpoint em cabeçalho `Link`/HTML, extração de alvos de
//! saída a partir da entrada genérica e a classificação de IP/URL do
//! anti-SSRF. Quem busca de verdade é o servidor, com conexão pinada no IP
//! validado por estas regras — validar aqui e conectar lá sem pinning seria
//! janela para DNS rebinding, por isso a fronteira é: este módulo diz o que
//! é público, o fetch prova que conectou exatamente nisso.
//!
//! O objeto de post continua genérico: a menção recebida vira
//! [`MentionData`] tipado (tipo de reação + tipo de post descoberto), nunca
//! um formato IndieWeb vazando para o centro.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use scraper::{ElementRef, Html, Selector};
use trama_core::{EntryType, ReactionActor, ReactionType, UniversalEntry};
use url::Url;

use crate::markdown::{escape_text, sanitize_html};

/// Teto do conteúdo de reação guardado/exibido, em caracteres. Reação é
/// comentário, não artigo republicado: quem quiser o texto inteiro segue o
/// link para a source.
pub const MAX_REACTION_CONTENT_CHARS: usize = 10_000;

/// Menção já verificada e traduzida: a source linka para o target e isto é
/// o que ela diz. O servidor transforma em `UniversalReaction`.
#[derive(Debug, Clone, PartialEq)]
pub struct MentionData {
    pub reaction_type: ReactionType,
    /// Post type discovery (SPEC-004): o tipo do post de origem, já tipado.
    pub entry_type: EntryType,
    /// Valor do `p-rsvp` (`yes`/`no`/`maybe`/`interested`), quando houver.
    pub rsvp: Option<String>,
    pub actor: ReactionActor,
    /// HTML já sanitizado e com teto. `None` para like/repost/bookmark sem
    /// texto próprio.
    pub content_html: Option<String>,
    /// `dt-published` normalizado para RFC 3339, quando a source declara um
    /// valor aproveitável.
    pub published_at: Option<String>,
    /// `u-url` da entrada de origem, ou a própria source.
    pub url: String,
}

/// Duas URLs são "a mesma" para fins de menção? Fragmento não conta, barra
/// final no caminho não conta, esquema/host/porta padrão o parser já
/// normaliza. Query conta: `?p=1` e `?p=2` são posts diferentes.
/// Autoridade de uma URL para comparações de "mesma casa": host em
/// minúsculas + porta efetiva (a explícita ou o padrão do esquema).
pub fn authority_of(url: &Url) -> Option<String> {
    let host = url.host_str()?.to_ascii_lowercase();
    match url.port_or_known_default() {
        Some(port) => Some(format!("{host}:{port}")),
        None => Some(host),
    }
}

pub fn urls_equivalent(a: &Url, b: &Url) -> bool {
    fn chave(url: &Url) -> String {
        let mut url = url.clone();
        url.set_fragment(None);
        let mut texto = url.to_string();
        if url.path().len() > 1 && texto.ends_with('/') {
            texto.pop();
        }
        texto
    }
    chave(a) == chave(b)
}

/// Resolve `href` contra a base, aceitando só http/https.
fn resolve(base: &Url, href: &str) -> Option<Url> {
    let url = base.join(href.trim()).ok()?;
    matches!(url.scheme(), "http" | "https").then_some(url)
}

fn has_class(element: ElementRef<'_>, class: &str) -> bool {
    element.value().classes().any(|c| c == class)
}

fn text_of(element: ElementRef<'_>) -> String {
    element
        .text()
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Elementos com a classe mf2 dada dentro da raiz (incluindo a raiz), sem
/// descer para dentro de um `h-entry`/`h-cite` aninhado que não seja a
/// própria raiz: comentário citado dentro do post não é propriedade dele.
fn properties<'a>(root: ElementRef<'a>, class: &str) -> Vec<ElementRef<'a>> {
    let mut found = Vec::new();
    if has_class(root, class) {
        found.push(root);
    }
    for element in root.descendent_elements() {
        if !has_class(element, class) {
            continue;
        }
        // Propriedade dentro de h-entry/h-cite aninhado é do aninhado
        // (comentário citado, post embutido), não desta raiz.
        let nested = class != "h-entry"
            && element
                .ancestors()
                .take_while(|ancestor| ElementRef::wrap(*ancestor) != Some(root))
                .any(|ancestor| {
                    ElementRef::wrap(ancestor).is_some_and(|ancestor| {
                        has_class(ancestor, "h-entry") || has_class(ancestor, "h-cite")
                    })
                });
        if !nested {
            found.push(element);
        }
    }
    found
}

fn first_property<'a>(root: ElementRef<'a>, class: &str) -> Option<ElementRef<'a>> {
    properties(root, class).into_iter().next()
}

/// Valor de propriedade `u-*`: href/src resolvido, ou texto quando a URL
/// veio escrita (mf2 permite `<span class="u-like-of">https://…</span>`).
fn u_values(root: ElementRef<'_>, class: &str, base: &Url) -> Vec<Url> {
    properties(root, class)
        .iter()
        .filter_map(|element| {
            element
                .attr("href")
                .or_else(|| element.attr("src"))
                .and_then(|href| resolve(base, href))
                .or_else(|| resolve(base, &text_of(*element)))
        })
        .collect()
}

fn p_value(root: ElementRef<'_>, class: &str) -> Option<String> {
    let element = first_property(root, class)?;
    let value = element
        .attr("value")
        .map(str::to_string)
        .unwrap_or_else(|| text_of(element));
    let value = value.trim().to_string();
    (!value.is_empty()).then_some(value)
}

/// A página (ou o elemento) linka para o target? Link de verdade: `a`,
/// `link` ou `area` com href resolvendo para o target, ou propriedade `u-*`
/// apontando para ele. Texto solto com a URL não conta — é assim que spam
/// cego e citação em texto puro ficam de fora da verificação, embora a
/// menção genérica aceite qualquer link real na página.
fn links_to(root: ElementRef<'_>, base: &Url, target: &Url) -> bool {
    let mut elements = vec![root];
    elements.extend(root.descendent_elements());
    elements.iter().any(|element| {
        let name = element.value().name();
        if matches!(name, "a" | "link" | "area") {
            if let Some(href) = element.attr("href") {
                if resolve(base, href).is_some_and(|url| urls_equivalent(&url, target)) {
                    return true;
                }
            }
        }
        // Propriedade u-* em elemento sem href (span/data com a URL).
        element.value().classes().any(|class| {
            class.starts_with("u-")
                && element
                    .attr("value")
                    .and_then(|value| resolve(base, value))
                    .is_some_and(|url| urls_equivalent(&url, target))
        })
    })
}

fn parse_author(entry: ElementRef<'_>, doc: &Html, base: &Url) -> ReactionActor {
    let host = base.host_str().unwrap_or_default().to_string();
    let mut actor = ReactionActor {
        native_id: Some(format!("{}://{}", base.scheme(), host)),
        name: Some(host.clone()),
        handle: Some(host),
        profile_url: Some(format!("{}://{}/", base.scheme(), base.authority())),
        avatar_url: None,
    };

    // p-author h-card dentro da entrada é a fonte boa.
    if let Some(author) = first_property(entry, "p-author") {
        if let Some(name) = p_value(author, "p-name") {
            actor.name = Some(cap_chars(&name, 200));
        } else {
            let text = text_of(author);
            if !text.is_empty() {
                actor.name = Some(cap_chars(&text, 200));
            }
        }
        if let Some(nickname) = p_value(author, "p-nickname") {
            actor.handle = Some(cap_chars(&nickname, 200));
        }
        if let Some(url) = u_values(author, "u-url", base).into_iter().next() {
            actor.profile_url = Some(url.to_string());
            actor.native_id = Some(url.to_string());
        } else if let Some(href) = author.attr("href").and_then(|href| resolve(base, href)) {
            actor.profile_url = Some(href.to_string());
            actor.native_id = Some(href.to_string());
        }
        if let Some(photo) = u_values(author, "u-photo", base).into_iter().next() {
            actor.avatar_url = Some(photo.to_string());
        }
        return actor;
    }

    // Sem p-author: rel=author da página, se houver.
    let selector = Selector::parse("a[rel~=\"author\"], link[rel~=\"author\"]")
        .expect("seletor estático válido");
    if let Some(link) = doc.select(&selector).next() {
        if let Some(url) = link.attr("href").and_then(|href| resolve(base, href)) {
            actor.profile_url = Some(url.to_string());
            actor.native_id = Some(url.to_string());
        }
        let text = text_of(link);
        if !text.is_empty() {
            actor.name = Some(cap_chars(&text, 200));
        }
    }
    actor
}

fn cap_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut capped: String = text.chars().take(max).collect();
    capped.push('…');
    capped
}

/// `dt-published` aproveitável vira RFC 3339; lixo vira `None` e quem chama
/// usa a hora da ingestão. Aceita data sozinha e espaço no lugar do `T`,
/// que é o que site IndieWeb de verdade publica.
fn normalize_published(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let bytes = raw.as_bytes();
    let digit = |index: usize| bytes.get(index).is_some_and(|b| b.is_ascii_digit());
    if raw.len() < 10
        || !digit(0)
        || !digit(1)
        || !digit(2)
        || !digit(3)
        || bytes.get(4) != Some(&b'-')
        || !digit(5)
        || !digit(6)
        || bytes.get(7) != Some(&b'-')
        || !digit(8)
        || !digit(9)
    {
        return None;
    }
    if raw.len() == 10 {
        return Some(format!("{raw}T00:00:00Z"));
    }
    let mut normalized = raw.replacen(' ', "T", 1);
    if !normalized.ends_with('Z')
        && !normalized[10..].contains('+')
        && !normalized[10..].contains('-')
    {
        normalized.push('Z');
    }
    // Só o formato é conferido aqui; data impossível (mês 13) ordena errado
    // mas não quebra nada, e rejeitar a menção por isso seria pior.
    Some(normalized)
}

/// Parseia a source e confirma a menção ao target. `None` = a source não
/// linka para o target (menção inválida ou removida — quem chama decide o
/// tombstone).
pub fn parse_mention(html: &str, source: &Url, target: &Url) -> Option<MentionData> {
    let doc = Html::parse_document(html);
    let root = doc.root_element();
    if !links_to(root, source, target) {
        return None;
    }

    // A h-entry que menciona: prefere a cujo u-url é a própria source
    // (página de permalink), senão a primeira que linka para o target.
    let entries = properties(root, "h-entry");
    let entry = entries
        .iter()
        .find(|entry| {
            u_values(**entry, "u-url", source)
                .iter()
                .any(|url| urls_equivalent(url, source))
                && links_to(**entry, source, target)
        })
        .or_else(|| {
            entries
                .iter()
                .find(|entry| links_to(**entry, source, target))
        })
        .copied();

    let Some(entry) = entry else {
        // Sem h-entry: menção genérica com o que houver — título da página
        // como conteúdo e o host como autor.
        let title = Selector::parse("title")
            .ok()
            .and_then(|selector| doc.select(&selector).next())
            .map(|title| text_of(title))
            .filter(|title| !title.is_empty());
        return Some(MentionData {
            reaction_type: ReactionType::Mention,
            entry_type: EntryType::Note,
            rsvp: None,
            actor: parse_author(root, &doc, source),
            content_html: title
                .map(|title| format!("<p>{}</p>", escape_text(&cap_chars(&title, 500)))),
            published_at: None,
            url: source.to_string(),
        });
    };

    let points_to_target = |class: &str| {
        u_values(entry, class, source)
            .iter()
            .any(|url| urls_equivalent(url, target))
    };
    let rsvp = p_value(entry, "p-rsvp")
        .map(|value| value.to_ascii_lowercase())
        .filter(|value| matches!(value.as_str(), "yes" | "no" | "maybe" | "interested"));

    // Post type discovery (SPEC-004) + tipo da reação, na mesma passada:
    // só vira like/repost/etc. se a propriedade aponta para ESTE target;
    // curtir outra página e citar esta no texto é menção, não curtida.
    let (reaction_type, entry_type) = if rsvp.is_some() && points_to_target("u-in-reply-to") {
        (ReactionType::Rsvp, EntryType::Rsvp)
    } else if points_to_target("u-like-of") {
        (ReactionType::Like, EntryType::Like)
    } else if points_to_target("u-repost-of") {
        (ReactionType::Repost, EntryType::Repost)
    } else if points_to_target("u-bookmark-of") {
        (ReactionType::Bookmark, EntryType::Bookmark)
    } else if points_to_target("u-in-reply-to") {
        (ReactionType::Reply, EntryType::Reply)
    } else {
        (ReactionType::Mention, EntryType::Note)
    };

    let content_html = mention_content(entry, reaction_type, rsvp.as_deref());
    let entry_type = if reaction_type == ReactionType::Mention
        && p_value(entry, "p-name").is_some()
        && content_html
            .as_deref()
            .is_some_and(|content| content.chars().count() > 280)
    {
        EntryType::Article
    } else {
        entry_type
    };

    let published_at = first_property(entry, "dt-published")
        .and_then(|element| {
            element
                .attr("datetime")
                .map(str::to_string)
                .or_else(|| Some(text_of(element)))
        })
        .and_then(|raw| normalize_published(&raw));

    let url = u_values(entry, "u-url", source)
        .into_iter()
        .next()
        .map(|url| url.to_string())
        .unwrap_or_else(|| source.to_string());

    Some(MentionData {
        reaction_type,
        entry_type,
        rsvp,
        actor: parse_author(entry, &doc, source),
        content_html,
        published_at,
        url,
    })
}

fn mention_content(
    entry: ElementRef<'_>,
    reaction_type: ReactionType,
    rsvp: Option<&str>,
) -> Option<String> {
    // Like/repost/bookmark sem texto próprio: o p-name costuma ser
    // "curtiu X" gerado pelo site de origem, ruído na caixa de reações.
    let textual = matches!(
        reaction_type,
        ReactionType::Reply | ReactionType::Mention | ReactionType::Rsvp
    );
    let mut content = None;
    if textual {
        if let Some(element) = first_property(entry, "e-content") {
            let clean = sanitize_html(&element.inner_html());
            if !clean.trim().is_empty() {
                content = Some(cap_chars(&clean, MAX_REACTION_CONTENT_CHARS));
            }
        }
        if content.is_none() {
            if let Some(text) = p_value(entry, "p-content").or_else(|| p_value(entry, "p-name")) {
                content = Some(format!(
                    "<p>{}</p>",
                    escape_text(&cap_chars(&text, MAX_REACTION_CONTENT_CHARS))
                ));
            }
        }
    }
    if let Some(rsvp) = rsvp {
        let label = match rsvp {
            "yes" => "confirmou presença",
            "no" => "não vai",
            "maybe" => "talvez vá",
            _ => "tem interesse",
        };
        content = Some(match content {
            Some(content) => format!("<p>{label}</p>{content}"),
            None => format!("<p>{label}</p>"),
        });
    }
    content
}

/// Descobre o endpoint webmention de um alvo: cabeçalho `Link` primeiro
/// (é o que a spec manda preferir), depois `<link>`/`<a rel="webmention">`
/// no HTML. Rel legado `http://webmention.org/` também vale.
pub fn discover_endpoint(link_headers: &[String], html: Option<&str>, base: &Url) -> Option<Url> {
    for header in link_headers {
        for part in split_link_header(header) {
            let mut uri = None;
            let mut is_webmention = false;
            for piece in part.split(';') {
                let piece = piece.trim();
                if let Some(rest) = piece.strip_prefix('<') {
                    uri = rest.strip_suffix('>').map(str::to_string);
                } else if let Some(rel) = piece
                    .strip_prefix("rel=")
                    .map(|rel| rel.trim().trim_matches('"'))
                {
                    is_webmention = rel
                        .split_whitespace()
                        .any(|token| token == "webmention" || token == "http://webmention.org/");
                }
            }
            if is_webmention {
                if let Some(endpoint) = uri.and_then(|uri| resolve(base, &uri)) {
                    return Some(endpoint);
                }
            }
        }
    }
    let html = html?;
    let doc = Html::parse_document(html);
    let selector = Selector::parse("link[href], a[href]").expect("seletor estático válido");
    for element in doc.select(&selector) {
        let rel = element.attr("rel").unwrap_or_default();
        if rel
            .split_whitespace()
            .any(|token| token == "webmention" || token == "http://webmention.org/")
        {
            if let Some(endpoint) = element.attr("href").and_then(|href| resolve(base, href)) {
                return Some(endpoint);
            }
        }
    }
    None
}

/// Divide um cabeçalho `Link` nas vírgulas fora de `<…>` e de aspas.
pub(crate) fn split_link_header(header: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut in_angle = false;
    let mut in_quotes = false;
    for ch in header.chars() {
        match ch {
            '<' if !in_quotes => in_angle = true,
            '>' if !in_quotes => in_angle = false,
            '"' if !in_angle => in_quotes = !in_quotes,
            ',' if !in_angle && !in_quotes => {
                parts.push(std::mem::take(&mut current));
                continue;
            }
            _ => {}
        }
        current.push(ch);
    }
    if !current.trim().is_empty() {
        parts.push(current);
    }
    parts
}

/// Alvos de webmention de saída de uma entrada: contexto de interação
/// primeiro, links http(s) do corpo em Markdown depois, sem duplicar, sem
/// apontar para a própria casa e sem a própria URL canônica.
pub fn outbound_targets(entry: &UniversalEntry) -> Vec<String> {
    let canonical = Url::parse(&entry.canonical_url).ok();
    // "Própria casa" é a autoridade (host + porta efetiva), não só o
    // host: duas instâncias no mesmo host em portas diferentes — duas
    // Trama locais, ou serviços vizinhos no mesmo domínio — são casas
    // diferentes e webmention entre elas é legítima. Comparar só o host
    // engolia a menção (achado da prova entre instâncias do #14).
    let own_authority = canonical.as_ref().and_then(authority_of);
    let mut targets: Vec<String> = Vec::new();
    let push = |candidate: &str, targets: &mut Vec<String>| {
        let Ok(url) = Url::parse(candidate.trim()) else {
            return;
        };
        if !matches!(url.scheme(), "http" | "https") {
            return;
        }
        if authority_of(&url) == own_authority {
            return;
        }
        if canonical
            .as_ref()
            .is_some_and(|canonical| urls_equivalent(&url, canonical))
        {
            return;
        }
        let text = url.to_string();
        if !targets.contains(&text) {
            targets.push(text);
        }
    };
    for candidate in entry
        .interaction
        .in_reply_to
        .iter()
        .chain(&entry.interaction.like_of)
        .chain(&entry.interaction.repost_of)
        .chain(&entry.interaction.bookmark_of)
    {
        push(candidate, &mut targets);
    }
    for candidate in markdown_links(&entry.body_markdown) {
        push(&candidate, &mut targets);
    }
    targets
}

/// Links de um Markdown: `[texto](url)`, `[texto](<url>)` e autolink
/// `<https://…>`. Varredura simples de propósito — link quebrado aqui só
/// significa webmention não enviada, nunca publicação quebrada.
fn markdown_links(markdown: &str) -> Vec<String> {
    let mut links = Vec::new();
    let mut index = 0;
    while index < markdown.len() {
        if markdown[index..].starts_with("](") {
            let rest = &markdown[index + 2..];
            let rest = rest.strip_prefix('<').unwrap_or(rest);
            let end = rest
                .find(|c: char| c == ')' || c == '>' || c.is_whitespace())
                .unwrap_or(rest.len());
            links.push(rest[..end].to_string());
            index += 2 + end;
        } else if markdown[index..].starts_with("<http") {
            let rest = &markdown[index + 1..];
            let end = rest.find('>').unwrap_or(rest.len());
            links.push(rest[..end].to_string());
            index += 1 + end;
        } else {
            index += markdown[index..].chars().next().map_or(1, char::len_utf8);
        }
    }
    links
}

/// Por que uma URL não pode ser buscada pelo servidor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuardError {
    /// Esquema que não é http/https.
    Scheme(String),
    /// Credencial embutida na URL (`https://user:pass@host/`).
    Credentials,
    /// Sem host, ou host local por nome (`localhost`, `*.local`, …).
    LocalHost(String),
    /// IP literal fora do espaço público.
    PrivateIp(IpAddr),
}

impl std::fmt::Display for GuardError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GuardError::Scheme(scheme) => write!(f, "esquema não permitido: {scheme}"),
            GuardError::Credentials => write!(f, "URL com credencial embutida"),
            GuardError::LocalHost(host) => write!(f, "host local não permitido: {host}"),
            GuardError::PrivateIp(ip) => write!(f, "IP não público: {ip}"),
        }
    }
}

impl std::error::Error for GuardError {}

/// Validação de URL antes de qualquer DNS: esquema, credencial, host local
/// por nome e IP literal. Nome público ainda precisa ter TODOS os IPs
/// resolvidos validados por [`is_public_ip`] antes de conectar — esta
/// função sozinha não é o anti-SSRF, é a primeira metade dele.
pub fn validate_fetch_url(url: &Url) -> Result<(), GuardError> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err(GuardError::Scheme(url.scheme().to_string()));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(GuardError::Credentials);
    }
    match url.host() {
        Some(url::Host::Ipv4(ip)) => {
            if is_public_ip(IpAddr::V4(ip)) {
                Ok(())
            } else {
                Err(GuardError::PrivateIp(IpAddr::V4(ip)))
            }
        }
        Some(url::Host::Ipv6(ip)) => {
            if is_public_ip(IpAddr::V6(ip)) {
                Ok(())
            } else {
                Err(GuardError::PrivateIp(IpAddr::V6(ip)))
            }
        }
        Some(url::Host::Domain(domain)) => {
            let domain = domain.trim_end_matches('.').to_ascii_lowercase();
            let local = domain == "localhost"
                || domain.ends_with(".localhost")
                || domain.ends_with(".local")
                || domain.ends_with(".internal")
                || domain.ends_with(".home.arpa")
                || !domain.contains('.');
            if local {
                Err(GuardError::LocalHost(domain))
            } else {
                Ok(())
            }
        }
        None => Err(GuardError::LocalHost(String::new())),
    }
}

/// O IP é endereçável publicamente na internet? Tudo que não é unicast
/// global é recusado: privado, loopback, link-local (inclui o metadata
/// 169.254.169.254), CGNAT, documentação, benchmarking, reservado,
/// multicast — e as formas v6 que embutem um v4 (mapeado, NAT64, 6to4,
/// Teredo) são julgadas pelo v4 embutido, que é para onde o pacote vai.
pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => is_public_ipv4(ip),
        IpAddr::V6(ip) => is_public_ipv6(ip),
    }
}

fn is_public_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(a == 0 // 0.0.0.0/8 "esta rede"
        || a == 10 // privado
        || a == 127 // loopback
        || (a == 100 && (64..128).contains(&b)) // CGNAT 100.64/10
        || (a == 169 && b == 254) // link-local + metadata de nuvem
        || (a == 172 && (16..32).contains(&b)) // privado
        || (a == 192 && b == 0 && c == 0) // 192.0.0.0/24 atribuições especiais
        || (a == 192 && b == 0 && c == 2) // TEST-NET-1
        || (a == 192 && b == 88 && c == 99) // 6to4 relay anycast (deprecado)
        || (a == 192 && b == 168) // privado
        || (a == 198 && (b == 18 || b == 19)) // benchmarking 198.18/15
        || (a == 198 && b == 51 && c == 100) // TEST-NET-2
        || (a == 203 && b == 0 && c == 113) // TEST-NET-3
        || a >= 224) // multicast + reservado + broadcast
}

fn is_public_ipv6(ip: Ipv6Addr) -> bool {
    let segments = ip.segments();
    // IPv4 mapeado/compatível e NAT64: julga pelo v4 embutido.
    if segments[..5] == [0, 0, 0, 0, 0] && (segments[5] == 0xffff || segments[5] == 0) {
        if ip.is_loopback() || ip.is_unspecified() {
            return false;
        }
        return is_public_ipv4(embedded_ipv4(&segments));
    }
    if segments[..3] == [0x64, 0xff9b, 0] && segments[3..6] == [0, 0, 0] {
        return is_public_ipv4(embedded_ipv4(&segments));
    }
    // 6to4 e Teredo embutem v4 nos segmentos seguintes; relay/encapsulamento
    // não é destino webmention legítimo nesta fatia.
    if segments[0] == 0x2002 || (segments[0] == 0x2001 && segments[1] == 0) {
        return false;
    }
    !(ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || (segments[0] & 0xffc0) == 0xfe80 // link-local fe80::/10
        || (segments[0] & 0xfe00) == 0xfc00 // unique local fc00::/7
        || (segments[0] == 0x2001 && segments[1] == 0x0db8) // documentação
        || (segments[0] == 0x2001 && segments[1] == 0x0002) // benchmarking
        || (segments[0] == 0x0100 && segments[1] == 0) // discard 100::/64
        || (segments[0] & 0xe000) != 0x2000) // fora do unicast global 2000::/3
}

fn embedded_ipv4(segments: &[u16; 8]) -> Ipv4Addr {
    Ipv4Addr::new(
        (segments[6] >> 8) as u8,
        segments[6] as u8,
        (segments[7] >> 8) as u8,
        segments[7] as u8,
    )
}
