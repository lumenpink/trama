//! Senha da operadora com Argon2id. Só o hash PHC mora no banco.

use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use rand::rngs::OsRng;
use trama_storage_sqlite::SqliteStore;

use crate::{IdentityError, Result};

/// Comprimento mínimo. Senha forte é requisito do ADR-006; 12 é o piso,
/// frase-senha continua bem-vinda.
pub const MIN_PASSWORD_LEN: usize = 12;

fn hash_password(password: &str) -> Result<String> {
    if password.chars().count() < MIN_PASSWORD_LEN {
        return Err(IdentityError::InvalidConfig(format!(
            "senha precisa de pelo menos {MIN_PASSWORD_LEN} caracteres"
        )));
    }
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .map_err(|err| IdentityError::Crypto(format!("hash de senha: {err}")))
}

/// Define a senha inicial. Se já existe, recusa: trocar é
/// [`change_password`], que exige a atual.
pub fn set_initial_password(store: &SqliteStore, password: &str, now: &str) -> Result<()> {
    if store.operator_password_hash()?.is_some() {
        return Err(IdentityError::Conflict(
            "senha já definida; use a troca de senha com a atual".to_string(),
        ));
    }
    store.save_operator_password_hash(&hash_password(password)?, now)?;
    Ok(())
}

/// Verdadeiro só se a senha confere. Sem senha definida, falso. A
/// comparação é a do verificador Argon2, em tempo constante para o hash.
pub fn verify_password(store: &SqliteStore, password: &str) -> Result<bool> {
    let Some(stored) = store.operator_password_hash()? else {
        return Ok(false);
    };
    let parsed = PasswordHash::new(&stored)
        .map_err(|err| IdentityError::Crypto(format!("hash de senha guardado ilegível: {err}")))?;
    Ok(Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok())
}

pub fn change_password(store: &SqliteStore, current: &str, new: &str, now: &str) -> Result<()> {
    if !verify_password(store, current)? {
        return Err(IdentityError::Conflict(
            "senha atual não confere".to_string(),
        ));
    }
    store.save_operator_password_hash(&hash_password(new)?, now)?;
    store.record_identity_event("password_change", None, now)?;
    Ok(())
}

/// Redefine a senha sem exigir a atual (ticket #98, SPEC-023):
/// é o caminho de recuperação quando a senha se perdeu. Vale
/// com ou sem senha prévia — o save é upsert — e grava o evento
/// próprio `password_reset`, pra auditoria distinguir reset de
/// setup e de troca. O mínimo de tamanho é o de sempre, cobrado
/// em [`hash_password`] antes de tocar o banco.
pub fn reset_password(store: &SqliteStore, new: &str, now: &str) -> Result<()> {
    store.save_operator_password_hash(&hash_password(new)?, now)?;
    store.record_identity_event("password_reset", None, now)?;
    Ok(())
}
