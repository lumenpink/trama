use trama_adapter_indieweb::{
    atom_feed, entry_path, json_feed, render_entry_page, render_home, JoajuRenderer,
    OperatorProfile,
};
use trama_core::{
    EntryType, InteractionContext, MediaAttachment, MediaKind, Protocol, ReactionActor,
    ReactionType, SyndicationRecord, SyndicationStatus, UniversalEntry, UniversalReaction,
    Visibility,
};

fn profile() -> OperatorProfile {
    OperatorProfile {
        handle: "lumen".into(),
        display_name: Some("Lumen".into()),
        summary: Some("Professora e desenvolvedora.".into()),
        avatar_url: Some("https://lumen.pink/avatar.jpg".into()),
        base_url: "https://lumen.pink".into(),
        rel_me: vec!["https://bsky.app/profile/lumen.pink".into()],
    }
}

fn entry(entry_type: EntryType, slug: &str) -> UniversalEntry {
    UniversalEntry {
        id: format!("id-{slug}"),
        slug: slug.into(),
        canonical_url: format!("https://lumen.pink/notes/{slug}"),
        entry_type,
        visibility: Visibility::Public,
        published_at: "2026-12-13T12:00:00Z".into(),
        updated_at: None,
        language: "pt-BR".into(),
        title: None,
        summary: None,
        body_markdown: "Olá, **mundo**.".into(),
        tags: vec!["trama".into()],
        wikilinks: vec![],
        attachments: vec![],
        interaction: InteractionContext::default(),
        location: None,
        metadata: Default::default(),
        author: None,
        content_warning: None,
        syndicated: vec![],
        extensions: Default::default(),
    }
}

#[test]
fn home_tem_h_card_rel_me_e_stream_publico() {
    let mut privada = entry(EntryType::Note, "segredo");
    privada.visibility = Visibility::Private;
    let mut nao_listada = entry(EntryType::Note, "discreta");
    nao_listada.visibility = Visibility::Unlisted;
    let html = render_home(
        &profile(),
        &[
            (entry(EntryType::Note, "ola"), vec![]),
            (privada, vec![]),
            (nao_listada, vec![]),
        ],
        &JoajuRenderer,
    );
    assert!(html.contains("class=\"h-card\""), "{html}");
    assert!(html.contains("rel=\"me\""), "{html}");
    assert!(html.contains("class=\"h-feed\""), "{html}");
    assert!(html.contains("h-entry"), "{html}");
    assert!(html.contains("<strong>mundo</strong>"), "{html}");
    assert!(!html.contains("segredo"), "{html}");
    assert!(!html.contains("discreta"), "{html}");
}

#[test]
fn pagina_por_tipo_com_mf2_completo() {
    let mut artigo = entry(EntryType::Article, "artigo");
    artigo.title = Some("Um artigo".into());
    artigo.summary = Some("Resumo.".into());
    // Os registros chegam ao lado da entrada (D2): o bloco de
    // sindicação rotula pelo protocolo do registro.
    let syndications = vec![SyndicationRecord {
        protocol: Protocol::ActivityPub,
        external_id: "https://lumen.pink/ap/objects/1".into(),
        external_cid: None,
        public_url: Some("https://lumen.pink/ap/objects/1".into()),
        status: SyndicationStatus::Published,
        synced_at: "2026-12-13T12:01:00Z".into(),
    }];
    let html = render_entry_page(&profile(), &artigo, &syndications, &[], &JoajuRenderer).unwrap();
    for trecho in [
        "p-name",
        "p-summary",
        "e-content",
        "u-url",
        "dt-published",
        "p-category",
        "u-syndication",
        "rel=\"syndication\"",
        "p-author h-card",
    ] {
        assert!(html.contains(trecho), "faltou {trecho}: {html}");
    }

    let mut foto = entry(EntryType::Photo, "foto");
    foto.attachments = vec![MediaAttachment {
        kind: MediaKind::Image,
        url: "https://lumen.pink/media/abc.jpg".into(),
        mime_type: "image/jpeg".into(),
        alt_text: Some("Um gato no telhado".into()),
        width: None,
        height: None,
        duration_secs: None,
        sha256: None,
        blurhash: None,
    }];
    let html = render_entry_page(&profile(), &foto, &[], &[], &JoajuRenderer).unwrap();
    assert!(html.contains("class=\"u-photo\""), "{html}");
    assert!(html.contains("alt=\"Um gato no telhado\""), "{html}");

    for (tipo, campo, classe) in [
        (EntryType::Reply, "in_reply_to", "u-in-reply-to"),
        (EntryType::Like, "like_of", "u-like-of"),
        (EntryType::Repost, "repost_of", "u-repost-of"),
        (EntryType::Bookmark, "bookmark_of", "u-bookmark-of"),
    ] {
        let mut e = entry(tipo, "interacao");
        let alvo = vec!["https://exemplo.org/post/1".to_string()];
        match campo {
            "in_reply_to" => e.interaction.in_reply_to = alvo,
            "like_of" => e.interaction.like_of = alvo,
            "repost_of" => e.interaction.repost_of = alvo,
            _ => e.interaction.bookmark_of = alvo,
        }
        let html = render_entry_page(&profile(), &e, &[], &[], &JoajuRenderer).unwrap();
        assert!(html.contains(classe), "{tipo:?}: {html}");
    }
    assert_eq!(entry_path(&artigo), "/articles/artigo");
}

#[test]
fn visibilidade_privada_nao_tem_pagina_e_unlisted_tem() {
    let mut privada = entry(EntryType::Note, "segredo");
    privada.visibility = Visibility::Private;
    assert!(render_entry_page(&profile(), &privada, &[], &[], &JoajuRenderer).is_none());
    let mut federada = entry(EntryType::Note, "so-rede");
    federada.visibility = Visibility::FederatedOnly;
    assert!(render_entry_page(&profile(), &federada, &[], &[], &JoajuRenderer).is_none());
    let mut nao_listada = entry(EntryType::Note, "discreta");
    nao_listada.visibility = Visibility::Unlisted;
    assert!(render_entry_page(&profile(), &nao_listada, &[], &[], &JoajuRenderer).is_some());
}

#[test]
fn reacoes_sao_u_comment_h_cite_com_escape_e_contadores() {
    let nota = entry(EntryType::Note, "ola");
    let reacao = UniversalReaction {
        id: "r1".into(),
        entry_id: nota.id.clone(),
        protocol: Protocol::ActivityPub,
        external_id: "https://mastodon.exemplo/status/1".into(),
        reaction_type: ReactionType::Reply,
        actor: ReactionActor {
            native_id: Some("https://mastodon.exemplo/users/maria".into()),
            name: Some("<script>alert(1)</script>Maria".into()),
            handle: Some("@maria@mastodon.exemplo".into()),
            profile_url: Some("javascript:alert(1)".into()),
            avatar_url: None,
        },
        content_html: Some("<p onclick=\"x()\">Adorei <script>alert(2)</script></p>".into()),
        parent_reaction_id: None,
        created_at: "2026-12-13T13:00:00Z".into(),
        ingested_at: "2026-12-13T13:01:00Z".into(),
    };
    let html = render_entry_page(&profile(), &nota, &[], &[reacao], &JoajuRenderer).unwrap();
    assert!(html.contains("u-comment h-cite"), "{html}");
    assert!(html.contains("1 respostas"), "{html}");
    assert!(html.contains("ActivityPub"), "{html}");
    assert!(!html.contains("<script"), "{html}");
    assert!(!html.contains("onclick"), "{html}");
    assert!(!html.contains("javascript:"), "{html}");
    // Só um h-entry na página: o da própria entrada, nunca o da reação.
    assert_eq!(html.matches("h-entry").count(), 1, "{html}");
}

#[test]
fn feeds_so_com_publicas_e_parseaveis() {
    let mut privada = entry(EntryType::Note, "segredo");
    privada.visibility = Visibility::Private;
    let entradas = vec![entry(EntryType::Note, "ola"), privada];

    let atom = atom_feed(&profile(), &entradas, &JoajuRenderer);
    assert!(
        atom.contains("<feed xmlns=\"http://www.w3.org/2005/Atom\">"),
        "{atom}"
    );
    assert!(atom.contains("https://lumen.pink/notes/ola"), "{atom}");
    assert!(!atom.contains("segredo"), "{atom}");
    // XML bem-formado o bastante: tags principais fecham na ordem.
    assert!(atom.trim_end().ends_with("</feed>"), "{atom}");
    assert_eq!(
        atom.matches("<entry>").count(),
        atom.matches("</entry>").count()
    );

    let json = json_feed(&profile(), &entradas, &JoajuRenderer);
    let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed["version"], "https://jsonfeed.org/version/1.1");
    assert_eq!(parsed["items"].as_array().unwrap().len(), 1);
    assert_eq!(parsed["items"][0]["id"], "https://lumen.pink/notes/ola");
}

#[test]
fn paginas_carregam_a_folha_padrao_embutida_sem_recurso_externo() {
    // SPEC-029 (#86): toda página do shell carrega a folha padrão
    // num bloco <style>, com as regras-chave, e nenhum recurso
    // externo de CSS.
    let home = render_home(
        &profile(),
        &[(entry(EntryType::Note, "ola"), vec![])],
        &JoajuRenderer,
    );
    let pagina = render_entry_page(
        &profile(),
        &entry(EntryType::Note, "ola"),
        &[],
        &[],
        &JoajuRenderer,
    )
    .unwrap();
    for (nome, html) in [("home", &home), ("entrada", &pagina)] {
        for trecho in [
            "<style>",
            "</style>",
            "max-width: 42rem",
            "prefers-color-scheme: dark",
            "max-width: 100%",
            "line-height",
            ".syndication",
        ] {
            assert!(html.contains(trecho), "{nome}: faltou {trecho}: {html}");
        }
        for proibido in [
            "rel=\"stylesheet\"",
            "@import",
            "http://fonts",
            "https://fonts",
        ] {
            assert!(
                !html.contains(proibido),
                "{nome}: recurso externo proibido {proibido}: {html}"
            );
        }
    }
}

fn sindicacao(protocol: Protocol, url: &str) -> SyndicationRecord {
    SyndicationRecord {
        protocol,
        external_id: url.into(),
        external_cid: None,
        public_url: Some(url.into()),
        status: SyndicationStatus::Published,
        synced_at: "2026-12-21T20:00:00Z".into(),
    }
}

#[test]
fn sindicacao_indieweb_rotula_pelo_servico_do_host() {
    // As 3 URLs reais da entrada do Nemo (prova viva do #85):
    // declaradas via Micropub, todas nascem com protocolo indie_web.
    let syndications = vec![
        sindicacao(
            Protocol::IndieWeb,
            "https://www.instagram.com/p/DhEdk2Oj9uK/",
        ),
        sindicacao(
            Protocol::IndieWeb,
            "https://www.threads.com/@lumenpink/post/DhEdrRTj2tB",
        ),
        sindicacao(
            Protocol::IndieWeb,
            "https://facebook.com/100083960546362/posts/pfbid02HHntSKDbkCBQ3wG6BfMVhHECAjBet1PvbKvTNgFQKtX4H5o2aBZApoZBWgEA6US9l/",
        ),
    ];
    let html = render_entry_page(
        &profile(),
        &entry(EntryType::Photo, "nemo"),
        &syndications,
        &[],
        &JoajuRenderer,
    )
    .unwrap();
    for nome in ["Instagram", "Threads", "Facebook"] {
        assert!(
            html.contains(&format!(">{nome}</a>")),
            "faltou o rótulo {nome}: {html}"
        );
    }
    assert!(
        !html.contains(">IndieWeb</a>"),
        "rótulo de protocolo vazou pra cópia declarada: {html}"
    );
}

#[test]
fn sindicacao_indieweb_host_desconhecido_rotula_pelo_host() {
    let syndications = vec![sindicacao(
        Protocol::IndieWeb,
        "https://blog.exemplo.org/posts/42",
    )];
    let html = render_entry_page(
        &profile(),
        &entry(EntryType::Note, "nota"),
        &syndications,
        &[],
        &JoajuRenderer,
    )
    .unwrap();
    assert!(
        html.contains(">blog.exemplo.org</a>"),
        "host desconhecido devia rotular pelo próprio host: {html}"
    );
}

#[test]
fn sindicacao_de_outro_protocolo_mantem_rotulo_do_protocolo() {
    // Mesmo num host conhecido, protocolo que não é indie_web
    // segue rotulado pelo protocolo (SPEC-030).
    let syndications = vec![sindicacao(
        Protocol::ActivityPub,
        "https://www.instagram.com/p/DhEdk2Oj9uK/",
    )];
    let html = render_entry_page(
        &profile(),
        &entry(EntryType::Note, "nota"),
        &syndications,
        &[],
        &JoajuRenderer,
    )
    .unwrap();
    assert!(
        html.contains(">ActivityPub</a>"),
        "protocolo não-IndieWeb devia manter o rótulo do protocolo: {html}"
    );
}
