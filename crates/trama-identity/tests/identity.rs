use std::future::Future;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::task::{Context, Poll, Waker};

use trama_core::ports::{Signer, SigningAlgorithm};
use trama_identity::{
    authenticate_api_token, change_password, create_api_token, list_api_tokens, reset_password,
    revoke_api_token, rotate_ap_key, setup, verify_password, ApSigner, IdentitySetup,
    SessionSigner,
};
use trama_storage_sqlite::SqliteStore;

fn block_on<F: Future>(future: F) -> F::Output {
    let waker = Waker::noop().clone();
    let mut context = Context::from_waker(&waker);
    let mut future = Box::pin(future);
    loop {
        match future.as_mut().poll(&mut context) {
            Poll::Ready(output) => return output,
            Poll::Pending => std::thread::yield_now(),
        }
    }
}

fn temp_dir(name: &str) -> PathBuf {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "trama-identity-test-{}-{}-{}",
        std::process::id(),
        name,
        COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn config() -> IdentitySetup {
    IdentitySetup {
        handle: "lumen".to_string(),
        display_name: Some("Lumen".to_string()),
        summary: None,
        base_url: "https://lumen.pink/".to_string(),
    }
}

const NOW: &str = "2026-12-13T12:00:00Z";
const PASSWORD: &str = "frase-senha-bem-longa-de-teste";

#[test]
fn setup_cria_e_repeticao_nao_sobrescreve() {
    let dir = temp_dir("setup");
    let secrets = dir.join("secrets");
    let store = SqliteStore::open_in_memory().unwrap();

    let first = setup(&store, &secrets, &config(), Some(PASSWORD), NOW).unwrap();
    assert!(first.created);
    assert_eq!(
        first.profile.ap_actor_uri.as_deref(),
        Some("https://lumen.pink/ap/actor")
    );
    assert_eq!(
        first.profile.ap_key_id.as_deref(),
        Some("https://lumen.pink/ap/actor#main-key")
    );
    assert_eq!(
        first.profile.ap_key_algorithm.as_deref(),
        Some("rsa_sha256")
    );
    assert!(first
        .profile
        .ap_public_key_pem
        .as_deref()
        .unwrap()
        .starts_with("-----BEGIN PUBLIC KEY-----"));

    // Segredo 0600, diretório 0700, chave privada fora do banco.
    let key_mode = std::fs::metadata(secrets.join("ap-private-key.pem"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(key_mode, 0o600);
    let dir_mode = std::fs::metadata(&secrets).unwrap().permissions().mode() & 0o777;
    assert_eq!(dir_mode, 0o700);

    let second = setup(
        &store,
        &secrets,
        &config(),
        Some("outra-senha-longa-aqui"),
        NOW,
    )
    .unwrap();
    assert!(!second.created);
    assert_eq!(second.profile, first.profile);
    // Senha da repetição não substituiu a original.
    assert!(verify_password(&store, PASSWORD).unwrap());
    assert!(!verify_password(&store, "outra-senha-longa-aqui").unwrap());

    // Trocar domínio em setup repetido é conflito, não migração silenciosa.
    let mut other = config();
    other.base_url = "https://outro.exemplo".to_string();
    assert!(setup(&store, &secrets, &other, None, NOW).is_err());

    let events = store.identity_events().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].kind, "setup");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn setup_sem_segredo_falha_fechado() {
    let dir = temp_dir("sem-segredo");
    let secrets = dir.join("secrets");
    let store = SqliteStore::open_in_memory().unwrap();
    setup(&store, &secrets, &config(), None, NOW).unwrap();

    std::fs::remove_file(secrets.join("ap-private-key.pem")).unwrap();
    assert!(setup(&store, &secrets, &config(), None, NOW).is_err());
    assert!(rotate_ap_key(&store, &secrets, NOW).is_err());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn rotacao_arquiva_antiga_e_registra_evento() {
    let dir = temp_dir("rotacao");
    let secrets = dir.join("secrets");
    let store = SqliteStore::open_in_memory().unwrap();
    let first = setup(&store, &secrets, &config(), None, NOW).unwrap();

    let rotated = rotate_ap_key(&store, &secrets, "2026-12-14T09:30:00Z").unwrap();
    assert_ne!(rotated.old_fingerprint, rotated.new_fingerprint);
    assert_ne!(
        rotated.profile.ap_public_key_pem,
        first.profile.ap_public_key_pem
    );
    // key_id estável: a rede refaz a busca da chave no mesmo lugar.
    assert_eq!(rotated.profile.ap_key_id, first.profile.ap_key_id);

    let archived = secrets.join(&rotated.archived_key_file);
    assert!(archived.exists());
    assert_eq!(
        std::fs::metadata(&archived).unwrap().permissions().mode() & 0o777,
        0o600
    );

    // Setup repetido depois da rotação confere com a chave nova.
    let again = setup(&store, &secrets, &config(), None, NOW).unwrap();
    assert_eq!(again.profile, rotated.profile);

    let kinds: Vec<String> = store
        .identity_events()
        .unwrap()
        .into_iter()
        .map(|event| event.kind)
        .collect();
    assert_eq!(kinds, vec!["setup".to_string(), "key_rotation".to_string()]);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn senha_certa_errada_e_troca() {
    let dir = temp_dir("senha");
    let secrets = dir.join("secrets");
    let store = SqliteStore::open_in_memory().unwrap();
    setup(&store, &secrets, &config(), Some(PASSWORD), NOW).unwrap();

    assert!(verify_password(&store, PASSWORD).unwrap());
    assert!(!verify_password(&store, "frase-senha-bem-longa-de-testf").unwrap());

    // Troca exige a atual e o mínimo de tamanho.
    assert!(change_password(
        &store,
        "errada-errada-errada",
        "nova-frase-senha-longa",
        NOW
    )
    .is_err());
    assert!(change_password(&store, PASSWORD, "curta", NOW).is_err());
    change_password(&store, PASSWORD, "nova-frase-senha-longa", NOW).unwrap();
    assert!(!verify_password(&store, PASSWORD).unwrap());
    assert!(verify_password(&store, "nova-frase-senha-longa").unwrap());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn reset_define_sem_senha_previa_e_registra_evento() {
    let dir = temp_dir("reset-sem-previa");
    let secrets = dir.join("secrets");
    let store = SqliteStore::open_in_memory().unwrap();
    // Identidade nasce sem senha: não há operator_auth.
    setup(&store, &secrets, &config(), None, NOW).unwrap();
    assert!(store.operator_password_hash().unwrap().is_none());

    reset_password(&store, "frase-senha-nova-do-reset", NOW).unwrap();
    assert!(verify_password(&store, "frase-senha-nova-do-reset").unwrap());

    // Evento próprio, distinto de setup e de troca.
    let kinds: Vec<String> = store
        .identity_events()
        .unwrap()
        .into_iter()
        .map(|event| event.kind)
        .collect();
    assert_eq!(
        kinds,
        vec!["setup".to_string(), "password_reset".to_string()]
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn reset_substitui_senha_previa_sem_pedir_a_atual() {
    let dir = temp_dir("reset-com-previa");
    let secrets = dir.join("secrets");
    let store = SqliteStore::open_in_memory().unwrap();
    setup(&store, &secrets, &config(), Some(PASSWORD), NOW).unwrap();

    // A assinatura nem recebe a atual: reset não é troca.
    reset_password(&store, "outra-frase-senha-do-reset", NOW).unwrap();
    assert!(!verify_password(&store, PASSWORD).unwrap());
    assert!(verify_password(&store, "outra-frase-senha-do-reset").unwrap());

    let kinds: Vec<String> = store
        .identity_events()
        .unwrap()
        .into_iter()
        .map(|event| event.kind)
        .collect();
    assert!(kinds.contains(&"password_reset".to_string()), "{kinds:?}");
    assert!(!kinds.contains(&"password_change".to_string()), "{kinds:?}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn reset_recusa_senha_curta_e_nao_toca_o_banco() {
    let dir = temp_dir("reset-curta");
    let secrets = dir.join("secrets");
    let store = SqliteStore::open_in_memory().unwrap();
    setup(&store, &secrets, &config(), Some(PASSWORD), NOW).unwrap();

    assert!(reset_password(&store, "curta", NOW).is_err());
    // A senha viva segue a mesma e nenhum evento de reset nasceu.
    assert!(verify_password(&store, PASSWORD).unwrap());
    let kinds: Vec<String> = store
        .identity_events()
        .unwrap()
        .into_iter()
        .map(|event| event.kind)
        .collect();
    assert!(!kinds.contains(&"password_reset".to_string()), "{kinds:?}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn token_gerar_autenticar_listar_revogar() {
    let store = SqliteStore::open_in_memory().unwrap();
    let created = create_api_token(
        &store,
        "cli da lumen",
        vec!["post:write".to_string(), "reactions:read".to_string()],
        NOW,
    )
    .unwrap();
    assert!(created.token.starts_with("trama_"));

    let auth = authenticate_api_token(&store, &created.token, NOW)
        .unwrap()
        .unwrap();
    assert_eq!(auth.id, created.id);
    assert_eq!(auth.scopes.len(), 2);
    assert!(authenticate_api_token(&store, "trama_token-inventado", NOW)
        .unwrap()
        .is_none());

    // Listagem não revela hash nem token.
    let listed = list_api_tokens(&store).unwrap();
    assert_eq!(listed.len(), 1);
    assert!(!format!("{listed:?}").contains(&created.token));

    assert!(revoke_api_token(&store, &created.id, NOW).unwrap());
    assert!(authenticate_api_token(&store, &created.token, NOW)
        .unwrap()
        .is_none());
    assert!(!revoke_api_token(&store, &created.id, NOW).unwrap());

    // Escopo malformado e lista vazia são recusados na criação.
    assert!(create_api_token(&store, "x", vec![], NOW).is_err());
    assert!(create_api_token(&store, "x", vec!["POST WRITE".to_string()], NOW).is_err());
}

#[test]
fn assinatura_valida_e_adulteracao_rejeitada() {
    let dir = temp_dir("assinatura");
    let secrets = dir.join("secrets");
    let store = SqliteStore::open_in_memory().unwrap();
    let outcome = setup(&store, &secrets, &config(), None, NOW).unwrap();
    let key_id = outcome.profile.ap_key_id.clone().unwrap();
    let signer = ApSigner::load(key_id.clone(), &secrets).unwrap();

    let payload = b"(request-target): post /inbox\nhost: exemplo.social";
    let signature = block_on(signer.sign(&key_id, SigningAlgorithm::RsaSha256, payload)).unwrap();
    let public = block_on(signer.public_key(&key_id)).unwrap();
    assert_eq!(
        String::from_utf8(public.clone()).unwrap(),
        outcome.profile.ap_public_key_pem.unwrap()
    );
    assert!(
        block_on(signer.verify(&public, SigningAlgorithm::RsaSha256, payload, &signature)).unwrap()
    );

    // Payload adulterado e assinatura adulterada não verificam.
    assert!(!block_on(signer.verify(
        &public,
        SigningAlgorithm::RsaSha256,
        b"outro payload",
        &signature
    ))
    .unwrap());
    let mut tampered = signature.clone();
    tampered[0] ^= 0xff;
    assert!(
        !block_on(signer.verify(&public, SigningAlgorithm::RsaSha256, payload, &tampered)).unwrap()
    );

    // Algoritmo errado e key_id desconhecido são erro, não assinatura torta.
    assert!(block_on(signer.sign(&key_id, SigningAlgorithm::Ed25519, payload)).is_err());
    assert!(block_on(signer.sign(
        "https://outro.exemplo/ap/actor#main-key",
        SigningAlgorithm::RsaSha256,
        payload
    ))
    .is_err());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sessao_emite_verifica_expira_e_rejeita_adulteracao() {
    let dir = temp_dir("sessao");
    let secrets = dir.join("secrets");
    let signer = SessionSigner::load_or_create(&secrets).unwrap();
    let token = signer.issue("lumen", 2_000_000_000);
    assert_eq!(
        signer.verify(&token, 1_900_000_000).as_deref(),
        Some("lumen")
    );
    assert!(signer.verify(&token, 2_000_000_000).is_none());

    let mut tampered = token.clone();
    tampered.push('0');
    assert!(signer.verify(&tampered, 1_900_000_000).is_none());

    // Recarregar do mesmo diretório mantém as sessões válidas.
    let reloaded = SessionSigner::load_or_create(&secrets).unwrap();
    assert_eq!(
        reloaded.verify(&token, 1_900_000_000).as_deref(),
        Some("lumen")
    );
    assert_eq!(
        std::fs::metadata(secrets.join("session-secret.hex"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );

    let _ = std::fs::remove_dir_all(&dir);
}
