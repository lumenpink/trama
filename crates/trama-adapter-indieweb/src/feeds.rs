//! Feeds Atom e JSON Feed das entradas públicas.
//!
//! Só entra o que é listável (`public`): `unlisted` é link direto, e
//! `private`/`federated_only` não existem para fora.

use trama_core::UniversalEntry;

use crate::markdown::{escape_attr, escape_text, MarkdownRenderer};
use crate::render::{is_listable, OperatorProfile};

fn listable(entries: &[UniversalEntry]) -> impl Iterator<Item = &UniversalEntry> {
    entries.iter().filter(|entry| is_listable(entry))
}

fn entry_title(entry: &UniversalEntry) -> String {
    entry
        .title
        .clone()
        .filter(|title| !title.trim().is_empty())
        .unwrap_or_else(|| {
            let first_line = entry.body_markdown.lines().next().unwrap_or("").trim();
            if first_line.is_empty() {
                entry.slug.clone()
            } else {
                first_line.chars().take(80).collect()
            }
        })
}

fn content_html(entry: &UniversalEntry, renderer: &dyn MarkdownRenderer) -> String {
    renderer
        .render(&entry.body_markdown)
        .unwrap_or_else(|_| format!("<p>{}</p>", escape_text(&entry.body_markdown)))
}

/// Feed Atom 1.0.
pub fn atom_feed(
    profile: &OperatorProfile,
    entries: &[UniversalEntry],
    renderer: &dyn MarkdownRenderer,
) -> String {
    let base = profile.base_url.trim_end_matches('/');
    let updated = listable(entries)
        .map(|entry| entry.updated_at.as_deref().unwrap_or(&entry.published_at))
        .max()
        .unwrap_or("1970-01-01T00:00:00Z");
    let mut out = String::new();
    out.push_str("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n");
    out.push_str("<feed xmlns=\"http://www.w3.org/2005/Atom\">\n");
    out.push_str(&format!(
        "<title>{}</title>\n",
        escape_text(profile.display_name.as_deref().unwrap_or(&profile.handle))
    ));
    out.push_str(&format!("<id>{base}/</id>\n"));
    out.push_str(&format!(
        "<link rel=\"self\" type=\"application/atom+xml\" href=\"{base}/feed.xml\"/>\n"
    ));
    out.push_str(&format!(
        "<link rel=\"alternate\" type=\"text/html\" href=\"{base}/\"/>\n"
    ));
    out.push_str(&format!("<updated>{}</updated>\n", escape_text(updated)));
    out.push_str(&format!(
        "<author><name>{}</name><uri>{base}/</uri></author>\n",
        escape_text(profile.display_name.as_deref().unwrap_or(&profile.handle))
    ));
    for entry in listable(entries) {
        out.push_str("<entry>\n");
        out.push_str(&format!(
            "<title>{}</title>\n",
            escape_text(&entry_title(entry))
        ));
        out.push_str(&format!("<id>{}</id>\n", escape_text(&entry.canonical_url)));
        out.push_str(&format!(
            "<link rel=\"alternate\" type=\"text/html\" href=\"{}\"/>\n",
            escape_attr(&entry.canonical_url)
        ));
        out.push_str(&format!(
            "<published>{}</published>\n",
            escape_text(&entry.published_at)
        ));
        out.push_str(&format!(
            "<updated>{}</updated>\n",
            escape_text(entry.updated_at.as_deref().unwrap_or(&entry.published_at))
        ));
        if let Some(summary) = &entry.summary {
            out.push_str(&format!("<summary>{}</summary>\n", escape_text(summary)));
        }
        for tag in &entry.tags {
            out.push_str(&format!("<category term=\"{}\"/>\n", escape_attr(tag)));
        }
        out.push_str(&format!(
            "<content type=\"html\">{}</content>\n",
            escape_text(&content_html(entry, renderer))
        ));
        out.push_str("</entry>\n");
    }
    out.push_str("</feed>\n");
    out
}

/// JSON Feed 1.1.
pub fn json_feed(
    profile: &OperatorProfile,
    entries: &[UniversalEntry],
    renderer: &dyn MarkdownRenderer,
) -> String {
    let base = profile.base_url.trim_end_matches('/');
    let items: Vec<serde_json::Value> = listable(entries)
        .map(|entry| {
            let mut item = serde_json::json!({
                "id": entry.canonical_url,
                "url": entry.canonical_url,
                "title": entry_title(entry),
                "content_html": content_html(entry, renderer),
                "date_published": entry.published_at,
                "tags": entry.tags,
            });
            if let Some(summary) = &entry.summary {
                item["summary"] = serde_json::Value::String(summary.clone());
            }
            if let Some(updated) = &entry.updated_at {
                item["date_modified"] = serde_json::Value::String(updated.clone());
            }
            item
        })
        .collect();
    let feed = serde_json::json!({
        "version": "https://jsonfeed.org/version/1.1",
        "title": profile.display_name.as_deref().unwrap_or(&profile.handle),
        "home_page_url": format!("{base}/"),
        "feed_url": format!("{base}/feed.json"),
        "items": items,
    });
    serde_json::to_string_pretty(&feed).unwrap_or_else(|_| "{}".to_string())
}
