//! Parse mf2, descoberta e guarda anti-SSRF (ticket #7): a parte pura,
//! sem rede. O fetch pinado é provado nos testes do servidor.

use std::net::IpAddr;

use trama_adapter_indieweb::{
    discover_endpoint, is_public_ip, outbound_targets, parse_mention, validate_fetch_url,
};
use trama_core::{EntryType, InteractionContext, ReactionType, UniversalEntry, Visibility};
use url::Url;

fn url(texto: &str) -> Url {
    Url::parse(texto).unwrap()
}

const TARGET: &str = "https://lumen.pink/notes/ola";
const SOURCE: &str = "https://maria.exemplo/posts/1";

fn pagina(corpo: &str) -> String {
    format!(
        "<!DOCTYPE html><html><head><title>Post da Maria</title></head><body>{corpo}</body></html>"
    )
}

#[test]
fn reply_com_autor_e_conteudo_sanitizado() {
    let html = pagina(
        r#"<article class="h-entry">
          <a class="u-in-reply-to" href="https://lumen.pink/notes/ola">post</a>
          <span class="p-author h-card">
            <a class="p-name u-url" href="https://maria.exemplo/">Maria</a>
            <img class="u-photo" src="/maria.png" alt="">
          </span>
          <div class="e-content"><p>Concordo <strong>muito</strong>.</p>
          <script>alert(1)</script></div>
          <time class="dt-published" datetime="2026-12-13T10:00:00-03:00">hoje</time>
          <a class="u-url" href="https://maria.exemplo/posts/1">permalink</a>
        </article>"#,
    );
    let mention = parse_mention(&html, &url(SOURCE), &url(TARGET)).unwrap();
    assert_eq!(mention.reaction_type, ReactionType::Reply);
    assert_eq!(mention.entry_type, EntryType::Reply);
    assert_eq!(mention.actor.name.as_deref(), Some("Maria"));
    assert_eq!(
        mention.actor.profile_url.as_deref(),
        Some("https://maria.exemplo/")
    );
    assert_eq!(
        mention.actor.avatar_url.as_deref(),
        Some("https://maria.exemplo/maria.png")
    );
    let content = mention.content_html.unwrap();
    assert!(content.contains("Concordo"), "{content}");
    assert!(!content.contains("script"), "{content}");
    assert!(!content.contains("alert"), "{content}");
    assert_eq!(
        mention.published_at.as_deref(),
        Some("2026-12-13T10:00:00-03:00")
    );
}

#[test]
fn like_repost_bookmark_e_rsvp_pela_propriedade() {
    for (classe, esperado, tipo) in [
        ("u-like-of", ReactionType::Like, EntryType::Like),
        ("u-repost-of", ReactionType::Repost, EntryType::Repost),
        ("u-bookmark-of", ReactionType::Bookmark, EntryType::Bookmark),
    ] {
        let html = pagina(&format!(
            r#"<article class="h-entry"><a class="{classe}" href="{TARGET}">x</a>
               <span class="p-name">fez algo</span></article>"#
        ));
        let mention = parse_mention(&html, &url(SOURCE), &url(TARGET)).unwrap();
        assert_eq!(mention.reaction_type, esperado, "{classe}");
        assert_eq!(mention.entry_type, tipo, "{classe}");
        // Sem texto próprio, p-name gerado não vira conteúdo.
        assert_eq!(mention.content_html, None, "{classe}");
    }

    let html = pagina(&format!(
        r#"<article class="h-entry">
             <a class="u-in-reply-to" href="{TARGET}">festa</a>
             <data class="p-rsvp" value="yes">vou!</data>
           </article>"#
    ));
    let mention = parse_mention(&html, &url(SOURCE), &url(TARGET)).unwrap();
    assert_eq!(mention.reaction_type, ReactionType::Rsvp);
    assert_eq!(mention.rsvp.as_deref(), Some("yes"));
    assert!(mention.content_html.unwrap().contains("confirmou presença"));
}

#[test]
fn mencao_generica_e_curtida_de_outra_pagina() {
    // Link no texto, sem propriedade: menção, não reply.
    let html = pagina(&format!(
        r#"<article class="h-entry"><div class="e-content">
             <p>Li <a href="{TARGET}">isto aqui</a> e gostei.</p></div></article>"#
    ));
    let mention = parse_mention(&html, &url(SOURCE), &url(TARGET)).unwrap();
    assert_eq!(mention.reaction_type, ReactionType::Mention);

    // Curtiu outra página e citou esta: continua menção desta.
    let html = pagina(&format!(
        r#"<article class="h-entry">
             <a class="u-like-of" href="https://outra.exemplo/post">curti</a>
             <div class="e-content"><p>veja <a href="{TARGET}">também</a></p></div>
           </article>"#
    ));
    let mention = parse_mention(&html, &url(SOURCE), &url(TARGET)).unwrap();
    assert_eq!(mention.reaction_type, ReactionType::Mention);
}

#[test]
fn sem_h_entry_vira_mencao_com_titulo_e_sem_link_eh_none() {
    let html = pagina(&format!(r#"<p>olha <a href="{TARGET}">isso</a></p>"#));
    let mention = parse_mention(&html, &url(SOURCE), &url(TARGET)).unwrap();
    assert_eq!(mention.reaction_type, ReactionType::Mention);
    assert!(mention.content_html.unwrap().contains("Post da Maria"));
    assert_eq!(mention.actor.name.as_deref(), Some("maria.exemplo"));

    // URL em texto puro não é link: menção inválida/removida.
    let html = pagina(&format!("<p>antes eu linkava {TARGET} aqui</p>"));
    assert!(parse_mention(&html, &url(SOURCE), &url(TARGET)).is_none());

    // Link para outra coisa também não.
    let html = pagina(r#"<p><a href="https://lumen.pink/notes/outra">outra</a></p>"#);
    assert!(parse_mention(&html, &url(SOURCE), &url(TARGET)).is_none());
}

#[test]
fn link_relativo_e_barra_final_contam() {
    // Source na mesma casa (re-verificação interna) com href relativo.
    let html = pagina(
        r#"<article class="h-entry">
        <a class="u-in-reply-to" href="/notes/ola/">post</a>
        <div class="e-content"><p>oi</p></div></article>"#,
    );
    let mention = parse_mention(
        &html,
        &url("https://lumen.pink/notes/resposta"),
        &url(TARGET),
    )
    .unwrap();
    assert_eq!(mention.reaction_type, ReactionType::Reply);
}

#[test]
fn descoberta_prefere_cabecalho_link_e_resolve_relativo() {
    let base = url("https://maria.exemplo/posts/1");
    let headers = vec![
        r#"<https://maria.exemplo/feed.xml>; rel="alternate", </webmention>; rel="webmention""#
            .to_string(),
    ];
    let html = r#"<link rel="webmention" href="https://outra.exemplo/wm">"#;
    assert_eq!(
        discover_endpoint(&headers, Some(html), &base)
            .unwrap()
            .as_str(),
        "https://maria.exemplo/webmention"
    );

    // Sem cabeçalho: <a rel=webmention> no HTML, relativo resolvido.
    let html = r#"<a rel="webmention" href="../wm">webmention</a>"#;
    assert_eq!(
        discover_endpoint(&[], Some(html), &base).unwrap().as_str(),
        "https://maria.exemplo/wm"
    );

    // Rel legado e ausência total.
    let html = r#"<link rel="http://webmention.org/" href="https://maria.exemplo/legado">"#;
    assert!(discover_endpoint(&[], Some(html), &base).is_some());
    assert!(discover_endpoint(&[], Some("<p>nada</p>"), &base).is_none());
    assert!(discover_endpoint(&[], None, &base).is_none());
}

#[test]
fn alvos_de_saida_interacao_e_corpo_sem_propria_casa() {
    let entry = UniversalEntry {
        id: "e1".into(),
        slug: "ola".into(),
        canonical_url: TARGET.into(),
        entry_type: EntryType::Reply,
        visibility: Visibility::Public,
        published_at: "2026-12-13T12:00:00Z".into(),
        updated_at: None,
        language: "pt-BR".into(),
        title: None,
        summary: None,
        body_markdown: "Veja [o post](https://maria.exemplo/posts/1) e \
                        <https://joao.exemplo/nota>, de novo [ele](https://maria.exemplo/posts/1) \
                        e [interno](https://lumen.pink/notes/outra)."
            .into(),
        tags: vec![],
        wikilinks: vec![],
        attachments: vec![],
        interaction: InteractionContext {
            in_reply_to: vec!["https://maria.exemplo/posts/1".into()],
            like_of: vec!["at://did:plc:abc/app.bsky.feed.post/1".into()],
            ..Default::default()
        },
        location: None,
        metadata: Default::default(),
        author: None,
        content_warning: None,
        syndicated: vec![],
        extensions: Default::default(),
    };
    assert_eq!(
        outbound_targets(&entry),
        vec![
            "https://maria.exemplo/posts/1".to_string(),
            "https://joao.exemplo/nota".to_string(),
        ]
    );
}

#[test]
fn ip_publico_eh_so_unicast_global() {
    for bloqueado in [
        "127.0.0.1",
        "10.0.0.5",
        "172.16.0.1",
        "172.31.255.255",
        "192.168.1.1",
        "169.254.169.254",
        "100.64.0.1",
        "0.0.0.0",
        "0.1.2.3",
        "192.0.2.1",
        "198.51.100.1",
        "203.0.113.1",
        "198.18.0.1",
        "224.0.0.1",
        "240.0.0.1",
        "255.255.255.255",
        "::1",
        "::",
        "fe80::1",
        "fc00::1",
        "fd12:3456::1",
        "ff02::1",
        "2001:db8::1",
        "::ffff:127.0.0.1",
        "::ffff:10.0.0.1",
        "::ffff:169.254.169.254",
        "64:ff9b::a00:1", // NAT64 embutindo 10.0.0.1
        "2002:7f00:1::1", // 6to4 embutindo 127.0.0.1
    ] {
        let ip: IpAddr = bloqueado.parse().unwrap();
        assert!(!is_public_ip(ip), "{bloqueado} deveria ser bloqueado");
    }
    for publico in [
        "8.8.8.8",
        "1.1.1.1",
        "172.32.0.1",
        "100.128.0.1",
        "2606:4700:4700::1111",
        "::ffff:8.8.8.8",
        "64:ff9b::808:808",
    ] {
        let ip: IpAddr = publico.parse().unwrap();
        assert!(is_public_ip(ip), "{publico} deveria ser público");
    }
}

#[test]
fn url_de_fetch_recusa_esquema_credencial_e_host_local() {
    for recusada in [
        "ftp://maria.exemplo/arquivo",
        "file:///etc/passwd",
        "https://user:pass@maria.exemplo/",
        "http://localhost/admin",
        "http://servico.local/",
        "http://intranet/",
        "http://127.0.0.1:3000/",
        "http://[::1]/",
        "http://169.254.169.254/latest/meta-data/",
        "http://[::ffff:127.0.0.1]/",
    ] {
        assert!(
            validate_fetch_url(&url(recusada)).is_err(),
            "{recusada} deveria ser recusada"
        );
    }
    assert!(validate_fetch_url(&url("https://maria.exemplo/posts/1")).is_ok());
    assert!(validate_fetch_url(&url("https://8.8.8.8/")).is_ok());
}
