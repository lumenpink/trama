//! Layout de tenants (ticket #51, SPEC-020, ADR-007): a raiz de
//! tenants, a descoberta com fail-fast na partida e o tenant como
//! endereço dos componentes (banco, mídia, segredos) de um domínio.
//!
//! O que se prova aqui é o aceite do ticket: dois tenants de
//! fixture carregados da mesma raiz, cada um abrindo o **seu**
//! banco, a **sua** mídia e os **seus** segredos, sem vazar um
//! para o outro; e tenant malformado derrubando a descoberta com
//! erro que nomeia a pasta e o problema — nunca um tenant
//! silenciosamente ignorado.

use std::io::Cursor;
use std::path::{Path, PathBuf};

use trama_server::tenant::{discover_tenants, select_tenant};
use trama_storage_sqlite::{ActorProfile, SqliteStore};

const NOW: &str = "2026-12-15T12:00:00Z";

fn temp_root(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("trama-tenants-{}-{}", name, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Monta um tenant completo e válido no layout da SPEC-020.
fn make_tenant(root: &Path, domain: &str, handle: &str) -> PathBuf {
    let dir = root.join(domain);
    std::fs::create_dir_all(dir.join("media")).unwrap();
    std::fs::create_dir_all(dir.join("secrets")).unwrap();
    std::fs::write(
        dir.join("tenant.toml"),
        format!("handle = \"{handle}\"\ndisplay_name = \"Casa de {handle}\"\n"),
    )
    .unwrap();
    // O banco nasce pelo caminho de sempre: abrir é criar+migrar.
    let store = SqliteStore::open(dir.join("trama.db")).unwrap();
    drop(store);
    dir
}

fn profile(handle: &str, base_url: &str) -> ActorProfile {
    ActorProfile {
        handle: handle.into(),
        display_name: Some(format!("Casa de {handle}")),
        summary: None,
        avatar_url: None,
        base_url: base_url.into(),
        ap_actor_uri: None,
        ap_public_key_pem: None,
        ap_key_id: None,
        ap_key_algorithm: None,
        extensions: serde_json::json!({}),
        updated_at: NOW.into(),
    }
}

fn jpeg_bytes(width: u32, height: u32) -> Vec<u8> {
    let img = image::DynamicImage::new_rgb8(width, height);
    let mut buf = Vec::new();
    img.write_to(&mut Cursor::new(&mut buf), image::ImageFormat::Jpeg)
        .unwrap();
    buf
}

#[test]
fn descobre_dois_tenants_e_isola_os_componentes() {
    let root = temp_root("dois-tenants");
    make_tenant(&root, "beta.example", "beta");
    make_tenant(&root, "alfa.example", "alfa");

    let tenants = discover_tenants(&root).unwrap();
    assert_eq!(tenants.len(), 2);
    // Ordenados pelo domínio, independente da ordem de criação.
    assert_eq!(tenants[0].domain(), "alfa.example");
    assert_eq!(tenants[1].domain(), "beta.example");
    assert_eq!(tenants[0].config().handle, "alfa");
    assert_eq!(
        tenants[0].config().display_name.as_deref(),
        Some("Casa de alfa")
    );

    // Caminhos do layout, por tenant.
    let alfa = &tenants[0];
    let beta = &tenants[1];
    assert_eq!(alfa.db_path(), root.join("alfa.example").join("trama.db"));
    assert_eq!(alfa.media_dir(), root.join("alfa.example").join("media"));
    assert_eq!(
        alfa.secrets_dir(),
        root.join("alfa.example").join("secrets")
    );
    assert_ne!(alfa.db_path(), beta.db_path());
    assert_ne!(alfa.media_dir(), beta.media_dir());
    assert_ne!(alfa.secrets_dir(), beta.secrets_dir());

    // Banco: o que a alfa grava, a beta não enxerga.
    let store_alfa = alfa.open_store().unwrap();
    store_alfa
        .save_actor_profile(&profile("alfa", "https://alfa.example"))
        .unwrap();
    let store_beta = beta.open_store().unwrap();
    assert!(store_beta.actor_profile().unwrap().is_none());
    let lido = store_alfa.actor_profile().unwrap().unwrap();
    assert_eq!(lido.handle, "alfa");

    // Mídia: o arquivo da alfa mora na pasta da alfa, e só lá.
    let stored = alfa.media_store().store(&jpeg_bytes(8, 4)).unwrap();
    let arquivo_alfa = alfa.media_dir().join(&stored.file_name);
    let arquivo_beta = beta.media_dir().join(&stored.file_name);
    assert!(arquivo_alfa.is_file());
    assert!(!arquivo_beta.exists());

    // Segredos: o diretório endereçado é o de cada uma.
    std::fs::write(alfa.secrets_dir().join("marcador"), b"alfa").unwrap();
    assert!(alfa.secrets_dir().join("marcador").is_file());
    assert!(!beta.secrets_dir().join("marcador").exists());

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn arquivo_solto_na_raiz_nao_e_tenant() {
    let root = temp_root("arquivo-solto");
    make_tenant(&root, "casa.example", "casa");
    std::fs::write(root.join("LEIA-ME.txt"), "não sou um tenant").unwrap();

    let tenants = discover_tenants(&root).unwrap();
    assert_eq!(tenants.len(), 1);
    assert_eq!(tenants[0].domain(), "casa.example");

    let _ = std::fs::remove_dir_all(&root);
}

/// Cada quebra do layout tem de derrubar a descoberta com um erro
/// que nomeia a pasta do tenant e o problema.
#[test]
fn tenant_malformado_e_erro_nomeado() {
    type Quebra = Box<dyn Fn(&Path)>;
    let casos: Vec<(&str, Quebra, &str)> = vec![
        (
            "sem-tenant-toml",
            Box::new(|dir| {
                std::fs::remove_file(dir.join("tenant.toml")).unwrap();
            }),
            "tenant.toml",
        ),
        (
            "toml-invalido",
            Box::new(|dir| {
                std::fs::write(dir.join("tenant.toml"), b"handle = [").unwrap();
            }),
            "tenant.toml",
        ),
        (
            "sem-handle",
            Box::new(|dir| {
                std::fs::write(dir.join("tenant.toml"), b"display_name = \"X\"\n").unwrap();
            }),
            "handle",
        ),
        (
            "handle-vazio",
            Box::new(|dir| {
                std::fs::write(dir.join("tenant.toml"), b"handle = \"  \"\n").unwrap();
            }),
            "handle",
        ),
        (
            "campo-desconhecido",
            Box::new(|dir| {
                std::fs::write(
                    dir.join("tenant.toml"),
                    b"handle = \"casa\"\ncampo_inventado = 1\n",
                )
                .unwrap();
            }),
            "tenant.toml",
        ),
        (
            "dominio-divergente",
            Box::new(|dir| {
                std::fs::write(
                    dir.join("tenant.toml"),
                    b"handle = \"casa\"\ndomain = \"outro.example\"\n",
                )
                .unwrap();
            }),
            "domain",
        ),
        (
            "sem-banco",
            Box::new(|dir| {
                std::fs::remove_file(dir.join("trama.db")).unwrap();
            }),
            "trama.db",
        ),
        (
            "sem-media",
            Box::new(|dir| {
                std::fs::remove_dir_all(dir.join("media")).unwrap();
            }),
            "media",
        ),
        (
            "sem-secrets",
            Box::new(|dir| {
                std::fs::remove_dir_all(dir.join("secrets")).unwrap();
            }),
            "secrets",
        ),
    ];
    for (nome, quebra, palavra) in casos {
        let root = temp_root(nome);
        let dir = make_tenant(&root, "casa.example", "casa");
        quebra(&dir);
        let erro = discover_tenants(&root).unwrap_err().to_string();
        assert!(
            erro.contains("casa.example"),
            "caso {nome}: o erro devia nomear o tenant: {erro}"
        );
        assert!(
            erro.contains(palavra),
            "caso {nome}: o erro devia nomear o problema ({palavra}): {erro}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[test]
fn nome_de_pasta_invalido_e_erro_nomeado() {
    let root = temp_root("nome-invalido");
    // Pasta sem ponto não é domínio: é erro, não pasta pulada.
    make_tenant(&root, "semdominio", "casa");
    let erro = discover_tenants(&root).unwrap_err().to_string();
    assert!(
        erro.contains("semdominio"),
        "erro devia nomear a pasta: {erro}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn raiz_inexistente_e_raiz_vazia_sao_erros_nomeados() {
    let inexistente =
        std::env::temp_dir().join(format!("trama-tenants-inexistente-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&inexistente);
    let erro = discover_tenants(&inexistente).unwrap_err().to_string();
    assert!(
        erro.contains(&inexistente.display().to_string()),
        "erro devia nomear a raiz: {erro}"
    );

    let vazia = temp_root("raiz-vazia");
    let erro = discover_tenants(&vazia).unwrap_err().to_string();
    assert!(
        erro.contains(&vazia.display().to_string()),
        "erro devia nomear a raiz vazia: {erro}"
    );
    let _ = std::fs::remove_dir_all(&vazia);
}

#[test]
fn selecao_do_tenant_servido() {
    let root = temp_root("selecao");
    make_tenant(&root, "alfa.example", "alfa");
    let tenants = discover_tenants(&root).unwrap();
    // Um tenant só: é ele, sem escolha explícita.
    assert_eq!(
        select_tenant(&tenants, None).unwrap().domain(),
        "alfa.example"
    );
    assert_eq!(
        select_tenant(&tenants, Some("alfa.example"))
            .unwrap()
            .domain(),
        "alfa.example"
    );

    make_tenant(&root, "beta.example", "beta");
    let tenants = discover_tenants(&root).unwrap();
    // Escolha explícita vale com vários tenants.
    assert_eq!(
        select_tenant(&tenants, Some("beta.example"))
            .unwrap()
            .domain(),
        "beta.example"
    );
    // Sem escolha, com vários: erro nomeado listando os domínios.
    let erro = select_tenant(&tenants, None).unwrap_err().to_string();
    assert!(erro.contains("alfa.example"), "erro devia listar: {erro}");
    assert!(erro.contains("beta.example"), "erro devia listar: {erro}");
    // Escolha inexistente: erro nomeado.
    let erro = select_tenant(&tenants, Some("gama.example"))
        .unwrap_err()
        .to_string();
    assert!(
        erro.contains("gama.example"),
        "erro devia nomear a escolha: {erro}"
    );

    let _ = std::fs::remove_dir_all(&root);
}
