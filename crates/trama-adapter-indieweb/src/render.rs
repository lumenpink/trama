//! Renderização mf2 pura: entrada genérica → HTML, sem HTTP e sem banco.
//!
//! Quem chama (o servidor) busca perfil, entradas e reações no storage e
//! entrega aqui; este módulo só traduz. É o que mantém o objeto de post
//! independente de origem e destino.

use trama_core::{
    EntryType, MediaKind, Protocol, ReactionType, SyndicationRecord, SyndicationStatus,
    UniversalEntry, UniversalReaction, Visibility,
};

use crate::markdown::{escape_attr, escape_text, safe_http_url, sanitize_html, MarkdownRenderer};

/// Perfil público da operadora, como a página precisa dele. O servidor monta
/// isto a partir do `actor_profile` do storage; `rel_me` são as contas
/// vinculadas em outras redes, quando existirem no perfil.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OperatorProfile {
    pub handle: String,
    pub display_name: Option<String>,
    pub summary: Option<String>,
    pub avatar_url: Option<String>,
    pub base_url: String,
    pub rel_me: Vec<String>,
}

impl OperatorProfile {
    fn name(&self) -> &str {
        self.display_name
            .as_deref()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or(&self.handle)
    }

    fn home_url(&self) -> String {
        format!("{}/", self.base_url.trim_end_matches('/'))
    }
}

/// Coleção pública do tipo, primeiro segmento da rota canônica local.
pub fn entry_collection(entry_type: EntryType) -> &'static str {
    match entry_type {
        EntryType::Note => "notes",
        EntryType::Article => "articles",
        EntryType::Photo => "photos",
        EntryType::Audio => "audio",
        EntryType::Video => "videos",
        EntryType::Reply => "replies",
        EntryType::Like => "likes",
        EntryType::Repost => "reposts",
        EntryType::Bookmark => "bookmarks",
        EntryType::Review => "reviews",
        EntryType::Read => "reads",
        EntryType::Event => "events",
        EntryType::Rsvp => "rsvps",
        EntryType::Checkin => "checkins",
        EntryType::Listen => "listens",
        EntryType::Watch => "watches",
    }
}

/// Rota local da entrada: `/{colecao}/{slug}`.
pub fn entry_path(entry: &UniversalEntry) -> String {
    format!("/{}/{}", entry_collection(entry.entry_type), entry.slug)
}

/// A entrada tem página pública? `private` e `federated_only` não têm:
/// para o visitante elas não existem (404 limpo no servidor).
pub fn is_publicly_renderable(entry: &UniversalEntry) -> bool {
    matches!(entry.visibility, Visibility::Public | Visibility::Unlisted)
}

/// A entrada aparece em stream e feeds? Só `public`; `unlisted` é
/// acessível por link direto e nada mais.
pub fn is_listable(entry: &UniversalEntry) -> bool {
    entry.visibility == Visibility::Public
}

/// Folha de estilo padrão mínima (SPEC-029, #86): embutida em
/// toda página do shell, sem nenhum recurso externo. Vale pra
/// todos os tenants; muda com o binário.
const DEFAULT_CSS: &str = "\
body { font-family: system-ui, -apple-system, \"Segoe UI\", Roboto, sans-serif; \
max-width: 42rem; margin: 0 auto; padding: 1rem; line-height: 1.6; }
img { max-width: 100%; height: auto; }
article, section { margin-block: 1.5rem; }
p { margin-block: 0.75rem; }
.syndication { font-size: 0.875em; opacity: 0.75; }
@media (prefers-color-scheme: dark) {
  body { background: #16181d; color: #e8e8e8; }
  a { color: #8ab4f8; }
}
";

fn page_shell(
    profile: &OperatorProfile,
    title: &str,
    canonical: Option<&str>,
    body: &str,
) -> String {
    let canonical_tag = canonical
        .map(|url| format!("<link rel=\"canonical\" href=\"{}\">\n", escape_attr(url)))
        .unwrap_or_default();
    let base = profile.base_url.trim_end_matches('/');
    let authorization_endpoint = escape_attr(&crate::indieauth::authorization_endpoint_url(base));
    let token_endpoint = escape_attr(&crate::indieauth::token_endpoint_url(base));
    let micropub_endpoint = escape_attr(&crate::micropub::micropub_url(base));
    format!(
        "<!DOCTYPE html>\n<html lang=\"pt-BR\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <title>{}</title>\n{canonical_tag}\
         <link rel=\"alternate\" type=\"application/atom+xml\" title=\"Atom\" href=\"{base}/feed.xml\">\n\
         <link rel=\"alternate\" type=\"application/feed+json\" title=\"JSON Feed\" href=\"{base}/feed.json\">\n\
         <link rel=\"webmention\" href=\"{base}/webmention\">\n\
         <link rel=\"authorization_endpoint\" href=\"{authorization_endpoint}\">\n\
         <link rel=\"token_endpoint\" href=\"{token_endpoint}\">\n\
         <link rel=\"micropub\" href=\"{micropub_endpoint}\">\n\
         <style>\n{DEFAULT_CSS}</style>\n\
         </head>\n<body>\n{body}</body>\n</html>\n",
        escape_text(title)
    )
}

/// h-card da operadora, com `rel="me"` para as contas vinculadas.
fn render_h_card(profile: &OperatorProfile) -> String {
    let mut out = String::from("<section class=\"h-card\">\n");
    if let Some(avatar) = profile.avatar_url.as_deref().and_then(safe_http_url) {
        out.push_str(&format!(
            "<img class=\"u-photo\" src=\"{}\" alt=\"\">\n",
            escape_attr(avatar)
        ));
    }
    out.push_str(&format!(
        "<a class=\"p-name u-url\" href=\"{}\">{}</a>\n",
        escape_attr(&profile.home_url()),
        escape_text(profile.name())
    ));
    out.push_str(&format!(
        "<span class=\"p-nickname\">{}</span>\n",
        escape_text(&profile.handle)
    ));
    if let Some(summary) = &profile.summary {
        out.push_str(&format!(
            "<p class=\"p-note\">{}</p>\n",
            escape_text(summary)
        ));
    }
    for url in &profile.rel_me {
        if let Some(url) = safe_http_url(url) {
            out.push_str(&format!(
                "<a rel=\"me\" href=\"{}\">{}</a>\n",
                escape_attr(url),
                escape_text(url)
            ));
        }
    }
    out.push_str("</section>\n");
    out
}

/// Página raiz: h-card + stream recente (só entradas listáveis).
///
/// Cada entrada vem com os seus registros de sindicação: o bloco
/// "Publicado também em" rotula os links pelo protocolo do registro, e
/// registro é contabilidade do servidor (D2), não campo da entrada —
/// por isso ele chega explicitamente, ao lado da entrada (SPEC-026).
pub fn render_home(
    profile: &OperatorProfile,
    entries: &[(UniversalEntry, Vec<SyndicationRecord>)],
    renderer: &dyn MarkdownRenderer,
) -> String {
    let mut body = String::new();
    body.push_str(&render_h_card(profile));
    body.push_str("<main class=\"h-feed\">\n");
    for (entry, syndications) in entries.iter().filter(|(entry, _)| is_listable(entry)) {
        body.push_str(&render_entry_fragment(
            profile,
            entry,
            syndications,
            None,
            renderer,
        ));
    }
    body.push_str("</main>\n");
    page_shell(profile, profile.name(), Some(&profile.home_url()), &body)
}

/// Página da entrada, com bloco de reações. `None` quando a visibilidade
/// não permite página pública — o servidor responde 404 sem vazar existência.
pub fn render_entry_page(
    profile: &OperatorProfile,
    entry: &UniversalEntry,
    syndications: &[SyndicationRecord],
    reactions: &[UniversalReaction],
    renderer: &dyn MarkdownRenderer,
) -> Option<String> {
    if !is_publicly_renderable(entry) {
        return None;
    }
    let title = entry
        .title
        .clone()
        .unwrap_or_else(|| format!("{} — {}", entry.slug, profile.name()));
    let mut body = String::new();
    body.push_str(&render_h_card(profile));
    body.push_str("<main>\n");
    body.push_str(&render_entry_fragment(
        profile,
        entry,
        syndications,
        Some(reactions),
        renderer,
    ));
    body.push_str("</main>\n");
    Some(page_shell(
        profile,
        &title,
        Some(&entry.canonical_url),
        &body,
    ))
}

/// Fragmento `h-entry` de uma entrada. Com `reactions`, inclui o bloco
/// agregado; sem, é o item de stream.
pub fn render_entry_fragment(
    profile: &OperatorProfile,
    entry: &UniversalEntry,
    syndications: &[SyndicationRecord],
    reactions: Option<&[UniversalReaction]>,
    renderer: &dyn MarkdownRenderer,
) -> String {
    let mut out = String::from("<article class=\"h-entry\">\n");

    if let Some(title) = &entry.title {
        out.push_str(&format!(
            "<h1 class=\"p-name\">{}</h1>\n",
            escape_text(title)
        ));
    }
    if let Some(summary) = &entry.summary {
        out.push_str(&format!(
            "<p class=\"p-summary\">{}</p>\n",
            escape_text(summary)
        ));
    }

    // Contexto de interação: a que esta entrada responde/curte/reposta/salva.
    out.push_str(&interaction_links(
        "u-in-reply-to",
        "Em resposta a",
        &entry.interaction.in_reply_to,
    ));
    out.push_str(&interaction_links(
        "u-like-of",
        "Curtiu",
        &entry.interaction.like_of,
    ));
    out.push_str(&interaction_links(
        "u-repost-of",
        "Repostou",
        &entry.interaction.repost_of,
    ));
    out.push_str(&interaction_links(
        "u-bookmark-of",
        "Salvou",
        &entry.interaction.bookmark_of,
    ));

    for attachment in &entry.attachments {
        let Some(url) = safe_http_url(&attachment.url).or_else(|| {
            // Mídia local servida pelo próprio servidor pode ser caminho.
            attachment
                .url
                .starts_with('/')
                .then_some(attachment.url.as_str())
        }) else {
            continue;
        };
        let alt = attachment.alt_text.as_deref().unwrap_or("");
        match attachment.kind {
            MediaKind::Image => out.push_str(&format!(
                "<img class=\"u-photo\" src=\"{}\" alt=\"{}\">\n",
                escape_attr(url),
                escape_attr(alt)
            )),
            MediaKind::Audio => out.push_str(&format!(
                "<audio class=\"u-audio\" controls src=\"{}\"></audio>\n",
                escape_attr(url)
            )),
            MediaKind::Video => out.push_str(&format!(
                "<video class=\"u-video\" controls src=\"{}\"></video>\n",
                escape_attr(url)
            )),
            MediaKind::Document | MediaKind::Model3d => out.push_str(&format!(
                "<a class=\"u-attachment\" href=\"{}\">{}</a>\n",
                escape_attr(url),
                escape_text(if alt.is_empty() { url } else { alt })
            )),
        }
    }

    let content_html = renderer
        .render(&entry.body_markdown)
        .unwrap_or_else(|_| format!("<p>{}</p>", escape_text(&entry.body_markdown)));
    if !content_html.trim().is_empty() {
        out.push_str(&format!(
            "<div class=\"e-content\">\n{content_html}</div>\n"
        ));
    }

    out.push_str("<footer>\n");
    out.push_str(&format!(
        "<a class=\"u-url\" href=\"{}\"><time class=\"dt-published\" datetime=\"{}\">{}</time></a>\n",
        escape_attr(&entry.canonical_url),
        escape_attr(&entry.published_at),
        escape_text(&entry.published_at)
    ));
    if let Some(updated) = &entry.updated_at {
        out.push_str(&format!(
            "<time class=\"dt-updated\" datetime=\"{}\">{}</time>\n",
            escape_attr(updated),
            escape_text(updated)
        ));
    }
    out.push_str(&format!(
        "<span class=\"p-author h-card\"><a class=\"p-name u-url\" href=\"{}\">{}</a></span>\n",
        escape_attr(&profile.home_url()),
        escape_text(profile.name())
    ));
    for tag in &entry.tags {
        out.push_str(&format!(
            "<a class=\"p-category\" href=\"{}/tags/{}\">#{}</a>\n",
            escape_attr(profile.base_url.trim_end_matches('/')),
            escape_attr(tag),
            escape_text(tag)
        ));
    }
    // Sindicações publicadas: "publicado também em", com rel=syndication.
    let syndicated: Vec<_> = syndications
        .iter()
        .filter(|record| record.status == SyndicationStatus::Published)
        .filter_map(|record| {
            let url = record
                .public_url
                .as_deref()
                .or_else(|| safe_http_url(&record.external_id))?;
            safe_http_url(url).map(|url| (record.protocol, url))
        })
        .collect();
    if !syndicated.is_empty() {
        out.push_str("<p class=\"syndication\">Publicado também em: ");
        for (index, (protocol, url)) in syndicated.iter().enumerate() {
            if index > 0 {
                out.push_str(" · ");
            }
            out.push_str(&format!(
                "<a class=\"u-syndication\" rel=\"syndication\" href=\"{}\">{}</a>",
                escape_attr(url),
                escape_text(&syndication_label(*protocol, url))
            ));
        }
        out.push_str("</p>\n");
    }
    out.push_str("</footer>\n");

    if let Some(reactions) = reactions {
        out.push_str(&render_reactions(reactions));
    }
    out.push_str("</article>\n");
    out
}

fn interaction_links(class: &str, label: &str, targets: &[String]) -> String {
    let mut out = String::new();
    for target in targets {
        match safe_http_url(target) {
            Some(url) => out.push_str(&format!(
                "<p>{label}: <a class=\"{class}\" href=\"{}\">{}</a></p>\n",
                escape_attr(url),
                escape_text(url)
            )),
            // Alvo sem URL web (at://, hash twtxt): texto, nunca link quebrado.
            None => out.push_str(&format!(
                "<p>{label}: <span class=\"{class}\">{}</span></p>\n",
                escape_text(target)
            )),
        }
    }
    out
}

/// Nome legível do protocolo para badge e link de sindicação.
pub(crate) fn protocol_label(protocol: Protocol) -> &'static str {
    match protocol {
        Protocol::ActivityPub => "ActivityPub",
        Protocol::IndieWeb => "IndieWeb",
        Protocol::Nostr => "Nostr",
        Protocol::AtProto => "Bluesky",
        Protocol::Twtxt => "twtxt",
        Protocol::Garden => "Jardim",
        Protocol::Local => "Local",
    }
}

/// Host de uma URL http(s) já validada: sem esquema, porta,
/// caminho nem credenciais, em minúsculas.
fn url_host(url: &str) -> &str {
    let sem_esquema = url
        .split_once("://")
        .map(|(_, resto)| resto)
        .unwrap_or(url);
    let autoridade = sem_esquema
        .split(['/', '?', '#'])
        .next()
        .unwrap_or(sem_esquema);
    let sem_credencial = autoridade
        .rsplit_once('@')
        .map(|(_, host)| host)
        .unwrap_or(autoridade);
    sem_credencial
        .split(':')
        .next()
        .unwrap_or(sem_credencial)
        .trim()
}

/// Rótulo do link de sindicação (SPEC-030): cópia declarada via
/// Micropub nasce com protocolo `indie_web`, que diz como ela foi
/// declarada, não onde está — pra ela, o rótulo é o nome do
/// serviço dono do host da URL, ou o próprio host. Pros demais
/// protocolos, o rótulo segue o do protocolo.
fn syndication_label(protocol: Protocol, url: &str) -> String {
    if protocol != Protocol::IndieWeb {
        return protocol_label(protocol).to_string();
    }
    let host = url_host(url).to_ascii_lowercase();
    let eh_ou_subdominio = |dominio: &str| {
        host == dominio
            || host
                .strip_suffix(dominio)
                .is_some_and(|prefixo| prefixo.ends_with('.'))
    };
    if eh_ou_subdominio("instagram.com") {
        "Instagram".to_string()
    } else if eh_ou_subdominio("threads.com") || eh_ou_subdominio("threads.net") {
        "Threads".to_string()
    } else if eh_ou_subdominio("facebook.com") {
        "Facebook".to_string()
    } else {
        host
    }
}

fn reaction_label(reaction_type: ReactionType) -> &'static str {
    match reaction_type {
        ReactionType::Like => "curtida",
        ReactionType::Reply => "resposta",
        ReactionType::Repost => "repost",
        ReactionType::Quote => "citação",
        ReactionType::Bookmark => "bookmark",
        ReactionType::Mention => "menção",
        ReactionType::Rsvp => "rsvp",
    }
}

/// Bloco de reações agregadas: contadores por tipo e lista como
/// `u-comment h-cite` — nunca `h-entry`, para não gerar eco (ADR-004).
pub fn render_reactions(reactions: &[UniversalReaction]) -> String {
    let count = |kind: ReactionType| {
        reactions
            .iter()
            .filter(|reaction| reaction.reaction_type == kind)
            .count()
    };
    let mut out = String::from("<section id=\"reactions\">\n");
    out.push_str(&format!(
        "<p class=\"reactions-summary\">{} curtidas · {} respostas · {} reposts · {} citações · {} bookmarks · {} menções · {} rsvps</p>\n",
        count(ReactionType::Like),
        count(ReactionType::Reply),
        count(ReactionType::Repost),
        count(ReactionType::Quote),
        count(ReactionType::Bookmark),
        count(ReactionType::Mention),
        count(ReactionType::Rsvp),
    ));
    if reactions.is_empty() {
        out.push_str("</section>\n");
        return out;
    }
    out.push_str("<ul class=\"reactions\">\n");
    for reaction in reactions {
        out.push_str("<li class=\"u-comment h-cite\">\n");
        // Autor da reação: tudo escapado, URL só se for http/https.
        let actor_name = reaction
            .actor
            .name
            .as_deref()
            .or(reaction.actor.handle.as_deref())
            .unwrap_or("alguém");
        out.push_str("<span class=\"p-author h-card\">");
        if let Some(avatar) = reaction.actor.avatar_url.as_deref().and_then(safe_http_url) {
            out.push_str(&format!(
                "<img class=\"u-photo\" src=\"{}\" alt=\"\">",
                escape_attr(avatar)
            ));
        }
        match reaction
            .actor
            .profile_url
            .as_deref()
            .and_then(safe_http_url)
        {
            Some(url) => out.push_str(&format!(
                "<a class=\"p-name u-url\" href=\"{}\">{}</a>",
                escape_attr(url),
                escape_text(actor_name)
            )),
            None => out.push_str(&format!(
                "<span class=\"p-name\">{}</span>",
                escape_text(actor_name)
            )),
        }
        out.push_str("</span>\n");
        out.push_str(&format!(
            "<span class=\"reaction-kind\">{}</span> <span class=\"reaction-origin\">{}</span>\n",
            reaction_label(reaction.reaction_type),
            protocol_label(reaction.protocol)
        ));
        if let Some(content) = &reaction.content_html {
            // Já nasce sanitizado no ingestor; sanitiza de novo na exibição,
            // porque página pública não confia em dado de terceiro gravado.
            let clean = sanitize_html(content);
            if !clean.trim().is_empty() {
                out.push_str(&format!("<div class=\"e-content\">{clean}</div>\n"));
            }
        }
        out.push_str(&format!(
            "<time class=\"dt-published\" datetime=\"{}\">{}</time>\n",
            escape_attr(&reaction.created_at),
            escape_text(&reaction.created_at)
        ));
        out.push_str("</li>\n");
    }
    out.push_str("</ul>\n</section>\n");
    out
}
