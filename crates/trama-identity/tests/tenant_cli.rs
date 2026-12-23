//! CLI de tenants (ticket #54, SPEC-023, ADR-007): criar e
//! operar tenants pela CLI de identidade de sempre, dirigindo o
//! binário real.
//!
//! O que se prova aqui é o aceite do ticket pelo lado da CLI:
//! `tenant-create` materializa o layout completo e válido da
//! SPEC-020 (tenant.toml com a trava de domínio, banco migrado,
//! media/, secrets/ 0700 com arquivos 0600, perfil e senha pelo
//! setup existente); os comandos de sempre miram um tenant
//! explícito e **não enxergam o outro** (token criado num não
//! aparece nem é revogável no outro); e toda seleção quebrada é
//! erro nomeado — tenant inexistente, seleção ambígua e
//! desencontro de configuração, nunca fallback silencioso.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use trama_storage_sqlite::SqliteStore;

const BIN: &str = env!("CARGO_BIN_EXE_trama-identity");

/// Variáveis que a CLI lê: cada invocação de teste parte de um
/// ambiente limpo delas, para o ambiente da suíte não vazar.
const TRAMA_VARS: [&str; 10] = [
    "TRAMA_DB",
    "TRAMA_SECRETS_DIR",
    "TRAMA_TENANTS_DIR",
    "TRAMA_TENANT",
    "TRAMA_HANDLE",
    "TRAMA_DISPLAY_NAME",
    "TRAMA_BASE_URL",
    "TRAMA_PASSWORD",
    "TRAMA_NEW_PASSWORD",
    "TRAMA_MEDIA_DIR",
];

fn temp_root(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("trama-tenant-cli-{}-{}", name, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn cli(args: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new(BIN);
    for var in TRAMA_VARS {
        cmd.env_remove(var);
    }
    for (name, value) in envs {
        cmd.env(name, value);
    }
    cmd.args(args).output().unwrap()
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// Cria um tenant pela CLI e exige sucesso.
fn tenant_create(root: &Path, domain: &str, handle: &str, password: &str) -> Output {
    let out = cli(
        &["tenant-create", domain],
        &[
            ("TRAMA_TENANTS_DIR", root.to_str().unwrap()),
            ("TRAMA_HANDLE", handle),
            ("TRAMA_PASSWORD", password),
        ],
    );
    assert!(
        out.status.success(),
        "tenant-create {domain} falhou: {}",
        stderr(&out)
    );
    out
}

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn tenant_create_materializa_o_layout_completo() {
    let root = temp_root("layout");
    let out = cli(
        &["tenant-create", "blau.example"],
        &[
            ("TRAMA_TENANTS_DIR", root.to_str().unwrap()),
            ("TRAMA_HANDLE", "blau"),
            ("TRAMA_DISPLAY_NAME", "Blau, a agente"),
            ("TRAMA_PASSWORD", "senha-da-blau-123"),
        ],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stdout(&out).contains("blau.example"), "{}", stdout(&out));

    let dir = root.join("blau.example");
    // tenant.toml: handle, nome e a trava de domínio.
    let toml = std::fs::read_to_string(dir.join("tenant.toml")).unwrap();
    assert!(toml.contains("handle = \"blau\""), "{toml}");
    assert!(toml.contains("display_name = \"Blau, a agente\""), "{toml}");
    assert!(toml.contains("domain = \"blau.example\""), "{toml}");
    // Banco, mídia e segredos nos lugares da SPEC-020.
    assert!(dir.join("trama.db").is_file());
    assert!(dir.join("media").is_dir());
    let secrets = dir.join("secrets");
    assert!(secrets.is_dir());
    assert_eq!(mode(&secrets), 0o700, "secrets/ precisa nascer 0700");
    let mut arquivos = 0;
    for entry in std::fs::read_dir(&secrets).unwrap() {
        let path = entry.unwrap().path();
        assert_eq!(mode(&path), 0o600, "{} precisa ser 0600", path.display());
        arquivos += 1;
    }
    assert!(arquivos >= 2, "chave AP e segredo de sessão esperados");

    // O perfil é o do setup de sempre, com a base derivada do
    // domínio, e a senha inicial confere pelo verificador.
    let store = SqliteStore::open(dir.join("trama.db")).unwrap();
    let profile = store.actor_profile().unwrap().unwrap();
    assert_eq!(profile.handle, "blau");
    assert_eq!(profile.display_name.as_deref(), Some("Blau, a agente"));
    assert_eq!(profile.base_url, "https://blau.example");
    assert_eq!(
        profile.ap_actor_uri.as_deref(),
        Some("https://blau.example/ap/actor")
    );
    assert!(profile.ap_public_key_pem.is_some());
    assert!(
        trama_identity::verify_password(&store, "senha-da-blau-123").unwrap(),
        "a senha inicial do tenant precisa conferir"
    );
}

#[test]
fn tenant_create_recusa_dominio_invalido_e_tenant_existente() {
    let root = temp_root("recusas");

    for domain in ["sem-ponto", "com espaço.example", "MAIUSCULA.example"] {
        let out = cli(
            &["tenant-create", domain],
            &[
                ("TRAMA_TENANTS_DIR", root.to_str().unwrap()),
                ("TRAMA_HANDLE", "blau"),
            ],
        );
        assert!(!out.status.success(), "domínio {domain} devia ser recusado");
        assert!(
            stderr(&out).contains("domínio inválido"),
            "erro devia nomear o domínio inválido: {}",
            stderr(&out)
        );
        assert!(
            !root.join(domain).exists(),
            "domínio recusado não pode deixar pasta"
        );
    }

    tenant_create(&root, "blau.example", "blau", "senha-da-blau-123");
    let out = cli(
        &["tenant-create", "blau.example"],
        &[
            ("TRAMA_TENANTS_DIR", root.to_str().unwrap()),
            ("TRAMA_HANDLE", "outra"),
            ("TRAMA_PASSWORD", "senha-intrusa-456"),
        ],
    );
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("já existe"),
        "erro devia nomear que o tenant já existe: {}",
        stderr(&out)
    );
    // Nada foi adotado nem sobrescrito: o perfil segue o original.
    let store = SqliteStore::open(root.join("blau.example/trama.db")).unwrap();
    let profile = store.actor_profile().unwrap().unwrap();
    assert_eq!(profile.handle, "blau");
    assert!(trama_identity::verify_password(&store, "senha-da-blau-123").unwrap());
    assert!(!trama_identity::verify_password(&store, "senha-intrusa-456").unwrap());
}

#[test]
fn tokens_nao_vazam_entre_tenants() {
    let root = temp_root("tokens");
    tenant_create(&root, "alfa.example", "alfa", "senha-da-alfa-123");
    tenant_create(&root, "beta.example", "beta", "senha-da-beta-456");
    let tenants_dir = root.to_str().unwrap();

    let created = cli(
        &[
            "--tenant",
            "alfa.example",
            "token-create",
            "cli-teste",
            "post:write",
        ],
        &[("TRAMA_TENANTS_DIR", tenants_dir)],
    );
    assert!(created.status.success(), "{}", stderr(&created));
    let text = stdout(&created);
    assert!(text.contains("token (mostrado uma vez"), "{text}");
    let id = text
        .lines()
        .find_map(|line| line.strip_prefix("id: "))
        .expect("token-create imprime o id")
        .trim()
        .to_string();

    let list_alfa = cli(
        &["--tenant", "alfa.example", "token-list"],
        &[("TRAMA_TENANTS_DIR", tenants_dir)],
    );
    assert!(list_alfa.status.success(), "{}", stderr(&list_alfa));
    assert!(
        stdout(&list_alfa).contains("cli-teste"),
        "{}",
        stdout(&list_alfa)
    );
    assert!(
        stdout(&list_alfa).contains("ativo"),
        "{}",
        stdout(&list_alfa)
    );

    // A beta não enxerga o token da alfa…
    let list_beta = cli(
        &["--tenant", "beta.example", "token-list"],
        &[("TRAMA_TENANTS_DIR", tenants_dir)],
    );
    assert!(list_beta.status.success(), "{}", stderr(&list_beta));
    assert!(
        !stdout(&list_beta).contains("cli-teste"),
        "token da alfa vazou para a beta: {}",
        stdout(&list_beta)
    );

    // …nem consegue revogá-lo: o id é desconhecido no banco dela.
    let revoke_beta = cli(
        &["--tenant", "beta.example", "token-revoke", &id],
        &[("TRAMA_TENANTS_DIR", tenants_dir)],
    );
    assert!(revoke_beta.status.success(), "{}", stderr(&revoke_beta));
    assert!(
        stdout(&revoke_beta).contains("nada revogado"),
        "{}",
        stdout(&revoke_beta)
    );
    let list_alfa = cli(
        &["--tenant", "alfa.example", "token-list"],
        &[("TRAMA_TENANTS_DIR", tenants_dir)],
    );
    assert!(
        stdout(&list_alfa).contains("ativo"),
        "{}",
        stdout(&list_alfa)
    );
    assert!(
        !stdout(&list_alfa).contains("REVOGADO"),
        "a revogação na beta não pode tocar o token da alfa: {}",
        stdout(&list_alfa)
    );
}

#[test]
fn tenant_inexistente_e_selecao_ambigua_sao_erros_nomeados() {
    let root = temp_root("selecao");
    let tenants_dir = root.to_str().unwrap();
    tenant_create(&root, "alfa.example", "alfa", "senha-da-alfa-123");

    // Um tenant só na raiz: a seleção implícita é ele.
    let list = cli(&["token-list"], &[("TRAMA_TENANTS_DIR", tenants_dir)]);
    assert!(list.status.success(), "{}", stderr(&list));

    tenant_create(&root, "beta.example", "beta", "senha-da-beta-456");

    // Nome que não existe: erro que o nomeia e lista os reais.
    let out = cli(
        &["--tenant", "fantasma.example", "token-list"],
        &[("TRAMA_TENANTS_DIR", tenants_dir)],
    );
    assert!(!out.status.success());
    let err = stderr(&out);
    assert!(err.contains("fantasma.example"), "{err}");
    assert!(
        err.contains("alfa.example"),
        "devia listar os tenants: {err}"
    );
    assert!(
        err.contains("beta.example"),
        "devia listar os tenants: {err}"
    );

    // Vários tenants e nenhuma escolha: recusa nomeando todos —
    // operar “no primeiro” seria operar na pessoa errada.
    let out = cli(&["token-list"], &[("TRAMA_TENANTS_DIR", tenants_dir)]);
    assert!(!out.status.success());
    let err = stderr(&out);
    assert!(err.contains("alfa.example"), "{err}");
    assert!(err.contains("beta.example"), "{err}");

    // Pela variável, o mesmo comportamento.
    let out = cli(
        &["token-list"],
        &[
            ("TRAMA_TENANTS_DIR", tenants_dir),
            ("TRAMA_TENANT", "fantasma.example"),
        ],
    );
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("fantasma.example"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn desencontros_de_configuracao_sao_erros_nomeados() {
    let root = temp_root("desencontros");
    let tenants_dir = root.to_str().unwrap();

    // TRAMA_TENANT sem raiz de tenants.
    let out = cli(
        &["token-list"],
        &[
            ("TRAMA_TENANT", "alfa.example"),
            ("TRAMA_DB", root.join("solto.db").to_str().unwrap()),
            ("TRAMA_SECRETS_DIR", root.join("segredos").to_str().unwrap()),
        ],
    );
    assert!(!out.status.success());
    assert!(stderr(&out).contains("TRAMA_TENANT"), "{}", stderr(&out));

    // Raiz de tenants combinada com os caminhos de um domínio só.
    let out = cli(
        &["token-list"],
        &[
            ("TRAMA_TENANTS_DIR", tenants_dir),
            ("TRAMA_DB", root.join("solto.db").to_str().unwrap()),
        ],
    );
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("ambígua"),
        "erro devia nomear a ambiguidade: {}",
        stderr(&out)
    );

    // tenant-create fora do modo condomínio.
    let out = cli(
        &["tenant-create", "blau.example"],
        &[("TRAMA_HANDLE", "blau")],
    );
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("TRAMA_TENANTS_DIR"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn password_reset_substitui_a_senha_do_tenant() {
    let root = temp_root("reset-troca");
    tenant_create(&root, "blau.example", "blau", "senha-da-blau-123");
    let tenants_dir = root.to_str().unwrap();

    // Sem pedir a atual: o reset só lê a nova de TRAMA_PASSWORD.
    let out = cli(
        &["--tenant", "blau.example", "password-reset"],
        &[
            ("TRAMA_TENANTS_DIR", tenants_dir),
            ("TRAMA_PASSWORD", "senha-nova-da-blau-456"),
        ],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        stdout(&out).contains("senha redefinida"),
        "{}",
        stdout(&out)
    );

    let store = SqliteStore::open(root.join("blau.example/trama.db")).unwrap();
    assert!(trama_identity::verify_password(&store, "senha-nova-da-blau-456").unwrap());
    assert!(!trama_identity::verify_password(&store, "senha-da-blau-123").unwrap());
    let kinds: Vec<String> = store
        .identity_events()
        .unwrap()
        .into_iter()
        .map(|event| event.kind)
        .collect();
    assert!(kinds.contains(&"password_reset".to_string()), "{kinds:?}");
}

#[test]
fn password_reset_define_senha_em_tenant_sem_operator_auth() {
    let root = temp_root("reset-sem-previa");
    // Tenant nasce sem TRAMA_PASSWORD: identidade sem senha.
    let out = cli(
        &["tenant-create", "blau.example"],
        &[
            ("TRAMA_TENANTS_DIR", root.to_str().unwrap()),
            ("TRAMA_HANDLE", "blau"),
        ],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let store = SqliteStore::open(root.join("blau.example/trama.db")).unwrap();
    assert!(store.operator_password_hash().unwrap().is_none());
    drop(store);

    let out = cli(
        &["--tenant", "blau.example", "password-reset"],
        &[
            ("TRAMA_TENANTS_DIR", root.to_str().unwrap()),
            ("TRAMA_PASSWORD", "senha-estreante-789"),
        ],
    );
    assert!(out.status.success(), "{}", stderr(&out));

    let store = SqliteStore::open(root.join("blau.example/trama.db")).unwrap();
    assert!(trama_identity::verify_password(&store, "senha-estreante-789").unwrap());
    let kinds: Vec<String> = store
        .identity_events()
        .unwrap()
        .into_iter()
        .map(|event| event.kind)
        .collect();
    assert!(kinds.contains(&"password_reset".to_string()), "{kinds:?}");
}

#[test]
fn password_reset_recusa_sem_env_e_com_senha_curta() {
    let root = temp_root("reset-recusas");
    tenant_create(&root, "blau.example", "blau", "senha-da-blau-123");
    let tenants_dir = root.to_str().unwrap();

    // Sem TRAMA_PASSWORD: recusa nomeando a variável.
    let out = cli(
        &["--tenant", "blau.example", "password-reset"],
        &[("TRAMA_TENANTS_DIR", tenants_dir)],
    );
    assert!(!out.status.success());
    assert!(stderr(&out).contains("TRAMA_PASSWORD"), "{}", stderr(&out));

    // Senha curta: recusa nomeando o mínimo — e a senha viva não muda.
    let out = cli(
        &["--tenant", "blau.example", "password-reset"],
        &[
            ("TRAMA_TENANTS_DIR", tenants_dir),
            ("TRAMA_PASSWORD", "curta"),
        ],
    );
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("pelo menos 12 caracteres"),
        "{}",
        stderr(&out)
    );

    let store = SqliteStore::open(root.join("blau.example/trama.db")).unwrap();
    assert!(trama_identity::verify_password(&store, "senha-da-blau-123").unwrap());
    let kinds: Vec<String> = store
        .identity_events()
        .unwrap()
        .into_iter()
        .map(|event| event.kind)
        .collect();
    assert!(!kinds.contains(&"password_reset".to_string()), "{kinds:?}");
}

#[test]
fn setup_no_tenant_deriva_handle_e_base_url_do_layout() {
    let root = temp_root("setup-deriva");
    tenant_create(&root, "blau.example", "blau", "senha-da-blau-123");

    // Sem TRAMA_HANDLE nem TRAMA_BASE_URL: o setup mirando o
    // tenant deriva os dois do layout (handle do tenant.toml,
    // base do domínio) e encontra a identidade que já existe.
    let out = cli(
        &["--tenant", "blau.example", "setup"],
        &[("TRAMA_TENANTS_DIR", root.to_str().unwrap())],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("já existia"), "{text}");
    assert!(text.contains("@blau"), "{text}");
}
