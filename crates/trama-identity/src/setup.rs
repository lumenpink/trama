//! Bootstrap idempotente e rotação da chave ActivityPub.
//!
//! Regras de falha fechada, para identidade nunca trocar em silêncio:
//! - Perfil existe e segredo confere: setup repetido devolve o que existe.
//! - Perfil existe e segredo sumiu ou não confere: erro, não gera outra.
//! - Segredo existe e perfil não: erro, não adota nem sobrescreve órfão.
//! - Trocar handle/base_url de identidade existente: erro; migração é ato
//!   explícito futuro, não efeito colateral de rodar o setup de novo.
//! - Rotação é o único caminho para chave nova, arquiva a antiga `0600` e
//!   registra o evento no diário.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use trama_storage_sqlite::{ActorProfile, SqliteStore};

use crate::keys::{
    generate_ap_keypair, parse_private_key_pem, private_key_pem, public_key_fingerprint,
    public_key_pem,
};
use crate::password::set_initial_password;
use crate::secrets::{read_secret, secret_exists, write_secret, AP_PRIVATE_KEY_FILE};
use crate::session::SessionSigner;
use crate::{IdentityError, Result};

/// Dados públicos da identidade a criar. Segredo nenhum entra aqui.
#[derive(Debug, Clone, PartialEq)]
pub struct IdentitySetup {
    pub handle: String,
    pub display_name: Option<String>,
    pub summary: Option<String>,
    /// Ex.: `https://lumen.pink` (sem barra final; barra é removida).
    pub base_url: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SetupOutcome {
    pub profile: ActorProfile,
    /// Verdadeiro só na primeira criação; repetição idempotente é falso.
    pub created: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RotationOutcome {
    pub profile: ActorProfile,
    pub old_fingerprint: String,
    pub new_fingerprint: String,
    /// Nome do arquivo onde a chave antiga ficou arquivada (`0600`).
    pub archived_key_file: String,
}

fn normalized_base_url(raw: &str) -> Result<String> {
    let base = raw.trim().trim_end_matches('/').to_string();
    let local = base.starts_with("http://localhost") || base.starts_with("http://127.0.0.1");
    if !base.starts_with("https://") && !local {
        return Err(IdentityError::InvalidConfig(format!(
            "base_url precisa ser https (ou http em localhost para desenvolvimento): {raw}"
        )));
    }
    if base.contains(char::is_whitespace) {
        return Err(IdentityError::InvalidConfig(
            "base_url com espaço não é URL".to_string(),
        ));
    }
    Ok(base)
}

fn actor_uri(base_url: &str) -> String {
    format!("{base_url}/ap/actor")
}

fn key_id(base_url: &str) -> String {
    format!("{}#main-key", actor_uri(base_url))
}

/// Confere que o segredo em disco é o par da chave pública do perfil.
fn check_secret_matches(secrets_dir: &Path, profile: &ActorProfile) -> Result<()> {
    let bytes = read_secret(secrets_dir, AP_PRIVATE_KEY_FILE)?.ok_or_else(|| {
        IdentityError::Secret(
            "perfil existe mas a chave privada sumiu do diretório de segredos; \
             restaure o arquivo ou rotacione explicitamente, setup não gera outra em silêncio"
                .to_string(),
        )
    })?;
    let pem = String::from_utf8(bytes)
        .map_err(|_| IdentityError::Secret("chave privada AP não é UTF-8".to_string()))?;
    let private = parse_private_key_pem(&pem)?;
    let public_pem = public_key_pem(&rsa::RsaPublicKey::from(&private))?;
    if profile.ap_public_key_pem.as_deref() != Some(public_pem.as_str()) {
        return Err(IdentityError::Conflict(
            "chave privada em disco não é o par da chave pública do perfil".to_string(),
        ));
    }
    Ok(())
}

/// Primeira subida cria perfil, chaves e segredo de sessão; repetição com a
/// mesma configuração devolve o existente sem tocar em nada. `password`, se
/// dada e ainda não houver senha, define a inicial; se já houver, é ignorada
/// (troca exige a atual, via [`crate::change_password`]).
pub fn setup(
    store: &SqliteStore,
    secrets_dir: &Path,
    config: &IdentitySetup,
    password: Option<&str>,
    now: &str,
) -> Result<SetupOutcome> {
    if config.handle.trim().is_empty()
        || !config
            .handle
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "._-".contains(c))
    {
        return Err(IdentityError::InvalidConfig(format!(
            "handle inválido {:?}: minúsculas, dígitos, ponto, hífen e sublinhado",
            config.handle
        )));
    }
    let base_url = normalized_base_url(&config.base_url)?;

    if let Some(profile) = store.actor_profile()? {
        if profile.handle != config.handle || profile.base_url != base_url {
            return Err(IdentityError::Conflict(format!(
                "identidade já existe para @{} em {}; setup não troca handle nem domínio",
                profile.handle, profile.base_url
            )));
        }
        check_secret_matches(secrets_dir, &profile)?;
        SessionSigner::load_or_create(secrets_dir)?;
        if let Some(password) = password {
            if store.operator_password_hash()?.is_none() {
                set_initial_password(store, password, now)?;
            }
        }
        return Ok(SetupOutcome {
            profile,
            created: false,
        });
    }

    if secret_exists(secrets_dir, AP_PRIVATE_KEY_FILE) {
        return Err(IdentityError::Conflict(
            "existe chave privada órfã sem perfil no banco; setup não adota nem sobrescreve — \
             investigue o diretório de segredos antes"
                .to_string(),
        ));
    }

    let (private, public_pem) = generate_ap_keypair()?;
    write_secret(
        secrets_dir,
        AP_PRIVATE_KEY_FILE,
        private_key_pem(&private)?.as_bytes(),
    )?;
    SessionSigner::load_or_create(secrets_dir)?;

    let profile = ActorProfile {
        handle: config.handle.clone(),
        display_name: config.display_name.clone(),
        summary: config.summary.clone(),
        avatar_url: None,
        base_url: base_url.clone(),
        ap_actor_uri: Some(actor_uri(&base_url)),
        ap_public_key_pem: Some(public_pem.clone()),
        ap_key_id: Some(key_id(&base_url)),
        ap_key_algorithm: Some("rsa_sha256".to_string()),
        extensions: serde_json::json!({}),
        updated_at: now.to_string(),
    };
    store.save_actor_profile(&profile)?;
    if let Some(password) = password {
        set_initial_password(store, password, now)?;
    }
    store.record_identity_event(
        "setup",
        Some(&format!(
            "key_id={} algoritmo=rsa_sha256 fingerprint={}",
            key_id(&base_url),
            public_key_fingerprint(&public_pem)
        )),
        now,
    )?;
    Ok(SetupOutcome {
        profile,
        created: true,
    })
}

/// Rotaciona a chave AP: gera par novo, arquiva a privada antiga com `0600`,
/// atualiza a pública do perfil (mesmo `key_id`, para a rede refazer a busca)
/// e registra o evento. Histórico de entradas e reações não é tocado.
pub fn rotate_ap_key(
    store: &SqliteStore,
    secrets_dir: &Path,
    now: &str,
) -> Result<RotationOutcome> {
    let mut profile = store.actor_profile()?.ok_or_else(|| {
        IdentityError::Conflict("sem perfil: rode o setup antes de rotacionar".to_string())
    })?;
    check_secret_matches(secrets_dir, &profile)?;
    let old_pem = profile.ap_public_key_pem.clone().unwrap_or_default();
    let old_fingerprint = public_key_fingerprint(&old_pem);

    let (private, new_public_pem) = generate_ap_keypair()?;
    let stamp: String = now.chars().filter(|c| c.is_ascii_digit()).collect();
    let archived_name = format!("{AP_PRIVATE_KEY_FILE}.{stamp}.bak");
    let current = secrets_dir.join(AP_PRIVATE_KEY_FILE);
    let archived = secrets_dir.join(&archived_name);
    if archived.exists() {
        return Err(IdentityError::Conflict(format!(
            "arquivo de arquivo {archived_name} já existe; rotação no mesmo segundo não sobrescreve"
        )));
    }

    // Arquiva a antiga e só então põe a nova no lugar; se o banco recusar,
    // tenta voltar os arquivos ao estado anterior.
    fs::rename(&current, &archived)?;
    fs::set_permissions(&archived, fs::Permissions::from_mode(0o600))?;
    if let Err(err) = write_secret(
        secrets_dir,
        AP_PRIVATE_KEY_FILE,
        private_key_pem(&private)?.as_bytes(),
    ) {
        let _ = fs::rename(&archived, &current);
        return Err(err);
    }

    profile.ap_public_key_pem = Some(new_public_pem.clone());
    profile.ap_key_algorithm = Some("rsa_sha256".to_string());
    profile.updated_at = now.to_string();
    if let Err(err) = store.save_actor_profile(&profile) {
        let _ = fs::remove_file(&current);
        let _ = fs::rename(&archived, &current);
        return Err(err.into());
    }

    let new_fingerprint = public_key_fingerprint(&new_public_pem);
    store.record_identity_event(
        "key_rotation",
        Some(&format!(
            "key_id={} fingerprint {old_fingerprint} -> {new_fingerprint}, antiga arquivada em {archived_name}",
            profile.ap_key_id.as_deref().unwrap_or("")
        )),
        now,
    )?;
    Ok(RotationOutcome {
        profile,
        old_fingerprint,
        new_fingerprint,
        archived_key_file: archived_name,
    })
}
