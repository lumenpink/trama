//! Fronteira de renderização Markdown → HTML.
//!
//! Quem renderiza é o Joaju, biblioteca embutida (ADR-006): a API real dele
//! é `joaju::compile_markdown_to_html`, que devolve um fragmento HTML
//! (CommonMark + GFM via pulldown-cmark, mais os blocos próprios de tabela,
//! química, lírica, diagramas). A fronteira existe para o adapter não
//! depender do formato interno do Joaju e para o ponto de troca ficar
//! explícito se um dia a renderização mudar.
//!
//! A saída do Joaju **não** é confiável por si só: HTML cru dentro do
//! Markdown atravessa o pulldown-cmark intacto. Por isso todo HTML que sai
//! daqui passa por [`sanitize_html`], allowlist estrita via ammonia.

use std::collections::HashSet;

/// Erro de renderização de Markdown.
#[derive(Debug, thiserror::Error)]
pub enum RenderError {
    #[error("joaju não compilou o markdown: {0}")]
    Joaju(String),
}

/// Fronteira de renderização. Implementação canônica: [`JoajuRenderer`].
pub trait MarkdownRenderer: Send + Sync {
    /// Renderiza Markdown para fragmento HTML já sanitizado.
    fn render(&self, markdown: &str) -> Result<String, RenderError>;
}

/// Renderizador embutido baseado no Joaju.
#[derive(Debug, Default, Clone, Copy)]
pub struct JoajuRenderer;

impl MarkdownRenderer for JoajuRenderer {
    fn render(&self, markdown: &str) -> Result<String, RenderError> {
        if markdown.trim().is_empty() {
            return Ok(String::new());
        }
        let html = joaju::compile_markdown_to_html(markdown).map_err(RenderError::Joaju)?;
        Ok(sanitize_html(&html))
    }
}

/// Sanitiza HTML de qualquer origem (corpo renderizado ou conteúdo de
/// reação de terceiro) com allowlist estrita.
///
/// Fora da lista: `script`, `iframe`, `style`, `form`, atributos `on*`,
/// `style` inline e URLs `javascript:`/`data:` em links. Dentro: o HTML
/// semântico que um post usa, tabelas, figuras e o SVG dos diagramas do
/// Joaju (elementos e atributos geométricos, sem eventos nem links).
pub fn sanitize_html(html: &str) -> String {
    let tags: HashSet<&str> = [
        "a",
        "abbr",
        "article",
        "aside",
        "audio",
        "b",
        "blockquote",
        "br",
        "caption",
        "cite",
        "code",
        "data",
        "dd",
        "del",
        "details",
        "dfn",
        "div",
        "dl",
        "dt",
        "em",
        "figcaption",
        "figure",
        "footer",
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
        "h6",
        "header",
        "hr",
        "i",
        "img",
        "input",
        "ins",
        "kbd",
        "li",
        "mark",
        "ol",
        "p",
        "pre",
        "q",
        "s",
        "section",
        "small",
        "span",
        "strong",
        "sub",
        "summary",
        "sup",
        "table",
        "tbody",
        "td",
        "tfoot",
        "th",
        "thead",
        "time",
        "tr",
        "u",
        "ul",
        "video",
        // SVG dos diagramas do Joaju (wireframe/sequence/graph).
        "svg",
        "g",
        "path",
        "circle",
        "rect",
        "line",
        "polyline",
        "polygon",
        "text",
        "tspan",
        "defs",
        "marker",
        "ellipse",
    ]
    .into_iter()
    .collect();

    ammonia::Builder::default()
        .tags(tags)
        .add_tag_attributes("a", &["href", "title", "class"])
        .add_tag_attributes("img", &["src", "alt", "title", "width", "height", "class"])
        .add_tag_attributes("audio", &["src", "controls", "class"])
        .add_tag_attributes(
            "video",
            &["src", "controls", "poster", "width", "height", "class"],
        )
        .add_tag_attributes("time", &["datetime", "class"])
        .add_tag_attributes("data", &["value", "class"])
        .add_tag_attributes("td", &["colspan", "rowspan", "align", "class"])
        .add_tag_attributes("th", &["colspan", "rowspan", "align", "scope", "class"])
        .add_tag_attributes("input", &["type", "checked", "disabled"])
        .add_tag_attributes("div", &["class", "data-engine", "data-language"])
        .add_tag_attributes("span", &["class"])
        .add_tag_attributes("figure", &["class"])
        .add_tag_attributes("figcaption", &["class"])
        .add_tag_attributes("pre", &["class"])
        .add_tag_attributes("code", &["class"])
        .add_tag_attributes(
            "svg",
            &[
                "viewbox",
                "width",
                "height",
                "xmlns",
                "role",
                "aria-label",
                "class",
            ],
        )
        .add_tag_attributes(
            "path",
            &["d", "fill", "stroke", "stroke-width", "transform", "class"],
        )
        .add_tag_attributes(
            "circle",
            &["cx", "cy", "r", "fill", "stroke", "stroke-width", "class"],
        )
        .add_tag_attributes(
            "ellipse",
            &[
                "cx",
                "cy",
                "rx",
                "ry",
                "fill",
                "stroke",
                "stroke-width",
                "class",
            ],
        )
        .add_tag_attributes(
            "rect",
            &[
                "x",
                "y",
                "width",
                "height",
                "rx",
                "ry",
                "fill",
                "stroke",
                "stroke-width",
                "class",
            ],
        )
        .add_tag_attributes(
            "line",
            &["x1", "y1", "x2", "y2", "stroke", "stroke-width", "class"],
        )
        .add_tag_attributes(
            "polyline",
            &["points", "fill", "stroke", "stroke-width", "class"],
        )
        .add_tag_attributes(
            "polygon",
            &["points", "fill", "stroke", "stroke-width", "class"],
        )
        .add_tag_attributes(
            "text",
            &["x", "y", "fill", "font-size", "text-anchor", "class"],
        )
        .add_tag_attributes("g", &["transform", "class"])
        .add_tag_attributes(
            "marker",
            &[
                "id",
                "viewbox",
                "refx",
                "refy",
                "markerwidth",
                "markerheight",
                "orient",
            ],
        )
        .url_schemes(["http", "https", "mailto"].into_iter().collect())
        .link_rel(Some("noopener noreferrer"))
        .clean(html)
        .to_string()
}

/// Escapa texto para conteúdo HTML.
pub(crate) fn escape_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(c),
        }
    }
    out
}

/// Escapa texto para atributo HTML entre aspas duplas.
pub(crate) fn escape_attr(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

/// Só devolve a URL se for http/https; qualquer outro esquema vira `None`
/// e quem chama renderiza texto puro em vez de link.
pub(crate) fn safe_http_url(url: &str) -> Option<&str> {
    let lower = url.trim().to_ascii_lowercase();
    if lower.starts_with("https://") || lower.starts_with("http://") {
        Some(url.trim())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joaju_renderiza_markdown_e_sanitiza_html_cru() {
        let renderer = JoajuRenderer;
        let html = renderer
            .render("# Título\n\nTexto com **ênfase** e <script>alert(1)</script> embutido.")
            .unwrap();
        assert!(html.contains("<h1"), "{html}");
        assert!(html.contains("<strong>ênfase</strong>"), "{html}");
        assert!(!html.contains("<script"), "{html}");
        assert!(!html.contains("alert(1)"), "{html}");
    }

    #[test]
    fn sanitizador_corta_eventos_e_esquemas_perigosos() {
        let sujo = r#"<p onclick="x()">oi</p><a href="javascript:alert(1)">clique</a>
            <img src="x" onerror="alert(1)"><iframe src="https://exemplo.org"></iframe>"#;
        let limpo = sanitize_html(sujo);
        assert!(!limpo.contains("onclick"), "{limpo}");
        assert!(!limpo.contains("javascript:"), "{limpo}");
        assert!(!limpo.contains("onerror"), "{limpo}");
        assert!(!limpo.contains("iframe"), "{limpo}");
    }

    #[test]
    fn markdown_vazio_renderiza_vazio() {
        assert_eq!(JoajuRenderer.render("  \n").unwrap(), "");
    }
}
