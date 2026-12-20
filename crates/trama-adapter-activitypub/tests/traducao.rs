//! Tradução UniversalEntry -> ActivityStreams: tipos, visibilidade e as
//! decisões declaradas (bookmark não federa, private não federa,
//! federated_only não é servível sem autenticação).

use serde_json::Value;
use trama_adapter_activitypub::{
    actor_document, delete_activity, entry_activity, entry_object, followers_document,
    is_publicly_fetchable, outbox_document, outbox_page_document, tombstone_object,
    update_activity, webfinger_document, ApProfile,
};
use trama_adapter_indieweb::JoajuRenderer;
use trama_core::{
    EntryType, InteractionContext, MediaAttachment, MediaKind, UniversalEntry, Visibility,
};

fn profile() -> ApProfile {
    ApProfile {
        handle: "lumen".into(),
        display_name: Some("Lumen Pink".into()),
        summary: Some("Professora & desenvolvedora <3".into()),
        avatar_url: Some("https://lumen.pink/avatar.png".into()),
        header_url: None,
        base_url: "https://lumen.pink".into(),
        actor_uri: Some("https://lumen.pink/ap/actor".into()),
        public_key_pem: Some("-----BEGIN PUBLIC KEY-----\nFAKE\n-----END PUBLIC KEY-----\n".into()),
        key_id: Some("https://lumen.pink/ap/actor#main-key".into()),
        rel_me: vec!["https://bsky.app/profile/lumen.pink".into()],
        also_known_as: vec!["https://social.example/users/lumen".into()],
        manually_approves_followers: false,
    }
}

fn entry(entry_type: EntryType, visibility: Visibility) -> UniversalEntry {
    UniversalEntry {
        id: "019354a2-7c10-7b20-8f12-3456789abcde".into(),
        slug: "ola-fediverso".into(),
        canonical_url: "https://lumen.pink/notes/ola-fediverso".into(),
        entry_type,
        visibility,
        published_at: "2026-12-13T12:00:00Z".into(),
        updated_at: None,
        language: "pt-BR".into(),
        title: None,
        summary: None,
        body_markdown: "Olá, **fediverso**! #trama @alguem@social.example".into(),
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
fn actor_person_completo_com_chave_e_links() {
    let doc = actor_document(&profile());
    assert_eq!(doc["type"], "Person");
    assert_eq!(doc["id"], "https://lumen.pink/ap/actor");
    assert_eq!(doc["preferredUsername"], "lumen");
    assert_eq!(doc["inbox"], "https://lumen.pink/ap/inbox");
    assert_eq!(doc["outbox"], "https://lumen.pink/ap/outbox");
    assert_eq!(doc["followers"], "https://lumen.pink/ap/followers");
    assert_eq!(
        doc["endpoints"]["sharedInbox"],
        "https://lumen.pink/ap/shared-inbox"
    );
    assert_eq!(
        doc["publicKey"]["id"],
        "https://lumen.pink/ap/actor#main-key"
    );
    assert_eq!(doc["publicKey"]["owner"], "https://lumen.pink/ap/actor");
    assert!(doc["publicKey"]["publicKeyPem"]
        .as_str()
        .unwrap()
        .contains("BEGIN PUBLIC KEY"));
    assert_eq!(doc["manuallyApprovesFollowers"], false);
    assert_eq!(doc["icon"]["type"], "Image");
    assert_eq!(doc["icon"]["mediaType"], "image/png");
    // Summary é texto puro no perfil: sai escapado dentro de <p>.
    assert_eq!(
        doc["summary"],
        "<p>Professora &amp; desenvolvedora &lt;3</p>"
    );
    assert_eq!(doc["alsoKnownAs"][0], "https://social.example/users/lumen");
    // rel_me vira PropertyValue, não alsoKnownAs.
    assert_eq!(doc["attachment"][0]["type"], "PropertyValue");
    assert!(doc["attachment"][0]["value"]
        .as_str()
        .unwrap()
        .contains("rel=\"me"));
    let context = doc["@context"].to_string();
    assert!(context.contains("activitystreams"), "{context}");
    assert!(context.contains("security"), "{context}");
}

#[test]
fn webfinger_certo_e_errado() {
    let profile = profile();
    let doc = webfinger_document(&profile, "acct:lumen@lumen.pink").unwrap();
    assert_eq!(doc["subject"], "acct:lumen@lumen.pink");
    assert_eq!(doc["links"][0]["rel"], "self");
    assert_eq!(doc["links"][0]["type"], "application/activity+json");
    assert_eq!(doc["links"][0]["href"], "https://lumen.pink/ap/actor");
    // Caixa não importa; pessoa/domínio errados não resolvem.
    assert!(webfinger_document(&profile, "acct:Lumen@LUMEN.PINK").is_some());
    assert!(webfinger_document(&profile, "acct:outra@lumen.pink").is_none());
    assert!(webfinger_document(&profile, "acct:lumen@outro.example").is_none());
    assert!(webfinger_document(&profile, "lumen@lumen.pink").is_none());
    assert!(webfinger_document(&profile, "https://lumen.pink/ap/actor").is_some());
}

#[test]
fn note_publica_vira_create_note_com_html_tags_e_source() {
    let profile = profile();
    let note = entry(EntryType::Note, Visibility::Public);
    let activity = entry_activity(&profile, &note, &JoajuRenderer)
        .unwrap()
        .unwrap();
    assert_eq!(activity["type"], "Create");
    assert_eq!(
        activity["id"],
        "https://lumen.pink/notes/ola-fediverso#create"
    );
    assert_eq!(activity["actor"], "https://lumen.pink/ap/actor");
    let object = &activity["object"];
    assert_eq!(object["type"], "Note");
    assert_eq!(object["id"], "https://lumen.pink/notes/ola-fediverso");
    assert_eq!(object["attributedTo"], "https://lumen.pink/ap/actor");
    assert!(object["content"]
        .as_str()
        .unwrap()
        .contains("<strong>fediverso</strong>"));
    assert_eq!(object["source"]["mediaType"], "text/markdown");
    assert_eq!(
        object["to"][0],
        "https://www.w3.org/ns/activitystreams#Public"
    );
    assert_eq!(object["cc"][0], "https://lumen.pink/ap/followers");
    let tags = object["tag"].as_array().unwrap();
    assert!(tags
        .iter()
        .any(|t| t["type"] == "Hashtag" && t["name"] == "#trama"));
    assert!(tags
        .iter()
        .any(|t| { t["type"] == "Mention" && t["href"] == "https://social.example/@alguem" }));
}

#[test]
fn article_photo_reply_mapeiam_como_spec() {
    let profile = profile();

    let mut article = entry(EntryType::Article, Visibility::Public);
    article.title = Some("Um artigo".into());
    article.summary = Some("Resumo do artigo".into());
    let object = entry_object(&profile, &article, &JoajuRenderer)
        .unwrap()
        .unwrap();
    assert_eq!(object["type"], "Article");
    assert_eq!(object["name"], "Um artigo");
    assert_eq!(object["summary"], "Resumo do artigo");

    let mut photo = entry(EntryType::Photo, Visibility::Public);
    photo.attachments = vec![MediaAttachment {
        kind: MediaKind::Image,
        url: "https://lumen.pink/media/foto.jpg".into(),
        mime_type: "image/jpeg".into(),
        alt_text: Some("Gato Miojo dormindo".into()),
        width: Some(1200),
        height: Some(900),
        duration_secs: None,
        sha256: None,
        blurhash: Some("LKO2:N%2Tw=w".into()),
    }];
    let object = entry_object(&profile, &photo, &JoajuRenderer)
        .unwrap()
        .unwrap();
    assert_eq!(object["type"], "Note");
    assert_eq!(object["attachment"][0]["type"], "Image");
    assert_eq!(object["attachment"][0]["mediaType"], "image/jpeg");
    assert_eq!(object["attachment"][0]["name"], "Gato Miojo dormindo");
    assert_eq!(object["attachment"][0]["blurhash"], "LKO2:N%2Tw=w");

    let mut reply = entry(EntryType::Reply, Visibility::Public);
    reply.interaction.in_reply_to = vec!["https://social.example/notes/42".into()];
    let object = entry_object(&profile, &reply, &JoajuRenderer)
        .unwrap()
        .unwrap();
    assert_eq!(object["inReplyTo"], "https://social.example/notes/42");
}

#[test]
fn like_e_repost_sao_atividades_sobre_o_alvo() {
    let profile = profile();

    let mut like = entry(EntryType::Like, Visibility::Public);
    like.interaction.like_of = vec!["https://social.example/notes/42".into()];
    let activity = entry_activity(&profile, &like, &JoajuRenderer)
        .unwrap()
        .unwrap();
    assert_eq!(activity["type"], "Like");
    assert_eq!(activity["object"], "https://social.example/notes/42");
    // Like não tem objeto próprio servível na URL canônica.
    assert!(entry_object(&profile, &like, &JoajuRenderer)
        .unwrap()
        .is_none());
    assert!(!is_publicly_fetchable(&like));

    let mut repost = entry(EntryType::Repost, Visibility::Unlisted);
    repost.interaction.repost_of = vec!["https://social.example/notes/43".into()];
    let activity = entry_activity(&profile, &repost, &JoajuRenderer)
        .unwrap()
        .unwrap();
    assert_eq!(activity["type"], "Announce");
    assert_eq!(activity["object"], "https://social.example/notes/43");
    // Unlisted: seguidoras em to, público em cc.
    assert_eq!(activity["to"][0], "https://lumen.pink/ap/followers");
    assert_eq!(
        activity["cc"][0],
        "https://www.w3.org/ns/activitystreams#Public"
    );
}

#[test]
fn visibilidade_decide_enderecamento_e_federacao() {
    let profile = profile();

    let federated = entry(EntryType::Note, Visibility::FederatedOnly);
    let object = entry_object(&profile, &federated, &JoajuRenderer)
        .unwrap()
        .unwrap();
    assert_eq!(object["to"][0], "https://lumen.pink/ap/followers");
    assert_eq!(object["cc"].as_array().unwrap().len(), 0);
    // Traduz para entrega, mas não é servível sem autenticação.
    assert!(!is_publicly_fetchable(&federated));

    // Followers (#13, SPEC-011): federa endereçado só à coleção de
    // seguidoras e não é servível sem autenticação, como federated_only.
    let followers_only = entry(EntryType::Note, Visibility::Followers);
    let object = entry_object(&profile, &followers_only, &JoajuRenderer)
        .unwrap()
        .unwrap();
    assert_eq!(object["to"][0], "https://lumen.pink/ap/followers");
    assert_eq!(object["cc"].as_array().unwrap().len(), 0);
    assert!(!is_publicly_fetchable(&followers_only));

    let private = entry(EntryType::Note, Visibility::Private);
    assert!(entry_object(&profile, &private, &JoajuRenderer)
        .unwrap()
        .is_none());
    assert!(entry_activity(&profile, &private, &JoajuRenderer)
        .unwrap()
        .is_none());
    assert!(delete_activity(&profile, &private, "2026-12-13T13:00:00Z").is_none());

    // Bookmark: sem equivalente AP, não federa nem vira objeto.
    let mut bookmark = entry(EntryType::Bookmark, Visibility::Public);
    bookmark.interaction.bookmark_of = vec!["https://example.org/artigo".into()];
    assert!(entry_activity(&profile, &bookmark, &JoajuRenderer)
        .unwrap()
        .is_none());
    assert!(entry_object(&profile, &bookmark, &JoajuRenderer)
        .unwrap()
        .is_none());
    assert!(!is_publicly_fetchable(&bookmark));
}

#[test]
fn update_e_delete_preservam_id_do_objeto() {
    let profile = profile();
    let mut note = entry(EntryType::Note, Visibility::Public);
    note.updated_at = Some("2026-12-13T15:30:00Z".into());
    let update = update_activity(&profile, &note, &JoajuRenderer)
        .unwrap()
        .unwrap();
    assert_eq!(update["type"], "Update");
    assert_eq!(update["object"]["id"], note.canonical_url);
    assert!(update["id"].as_str().unwrap().contains("#update-"));

    let delete = delete_activity(&profile, &note, "2026-12-13T16:00:00Z").unwrap();
    assert_eq!(delete["type"], "Delete");
    assert_eq!(delete["object"]["type"], "Tombstone");
    assert_eq!(delete["object"]["formerType"], "Note");
    assert_eq!(delete["object"]["id"], note.canonical_url);
    assert!(delete["object"].get("content").is_none());

    let tombstone = tombstone_object(&note, "2026-12-13T16:00:00Z");
    assert_eq!(tombstone["deleted"], "2026-12-13T16:00:00Z");

    // Apagar um like apaga a atividade, não o post alheio.
    let mut like = entry(EntryType::Like, Visibility::Public);
    like.interaction.like_of = vec!["https://social.example/notes/42".into()];
    let delete = delete_activity(&profile, &like, "2026-12-13T16:00:00Z").unwrap();
    assert_eq!(
        delete["object"],
        "https://lumen.pink/notes/ola-fediverso#like"
    );
}

#[test]
fn colecoes_so_contagem_e_outbox_paginada() {
    let profile = profile();
    let followers = followers_document(&profile, 7);
    assert_eq!(followers["totalItems"], 7);
    assert_eq!(followers["orderedItems"].as_array().unwrap().len(), 0);

    let outbox = outbox_document(&profile, 45);
    assert_eq!(outbox["type"], "OrderedCollection");
    assert_eq!(outbox["totalItems"], 45);
    assert_eq!(outbox["first"], "https://lumen.pink/ap/outbox?page=1");
    assert_eq!(outbox["last"], "https://lumen.pink/ap/outbox?page=last");

    let page2 = outbox_page_document(&profile, vec![Value::Null], 2, 20, 45);
    assert_eq!(page2["type"], "OrderedCollectionPage");
    assert_eq!(page2["partOf"], "https://lumen.pink/ap/outbox");
    assert_eq!(page2["next"], "https://lumen.pink/ap/outbox?page=3");
    assert_eq!(page2["prev"], "https://lumen.pink/ap/outbox?page=1");

    let last = outbox_page_document(&profile, vec![], 3, 20, 45);
    assert!(last.get("next").is_none());
}
