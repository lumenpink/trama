//! Tokens de API com escopo, sobre a tabela `api_tokens` do storage.
//! O token em si aparece uma vez, na criação; no banco só o SHA-256.

use rand::rngs::OsRng;
use rand::RngCore;
use sha2::{Digest, Sha256};
use trama_storage_sqlite::{ApiToken, SqliteStore};

use crate::{hex, IdentityError, Result};

/// Token recém-criado. `token` é a única cópia em texto puro: mostrar uma
/// vez para a operadora e nunca logar.
#[derive(Debug, Clone, PartialEq)]
pub struct CreatedToken {
    pub id: String,
    pub token: String,
}

/// Token como ele pode ser listado: sem hash, sem segredo.
#[derive(Debug, Clone, PartialEq)]
pub struct ApiTokenInfo {
    pub id: String,
    pub name: String,
    pub scopes: Vec<String>,
    pub created_at: String,
    pub last_used_at: Option<String>,
    pub revoked_at: Option<String>,
}

impl From<ApiToken> for ApiTokenInfo {
    fn from(token: ApiToken) -> Self {
        Self {
            id: token.id,
            name: token.name,
            scopes: token.scopes,
            created_at: token.created_at,
            last_used_at: token.last_used_at,
            revoked_at: token.revoked_at,
        }
    }
}

fn validate_scopes(scopes: &[String]) -> Result<()> {
    if scopes.is_empty() {
        return Err(IdentityError::InvalidConfig(
            "token precisa de pelo menos um escopo".to_string(),
        ));
    }
    for scope in scopes {
        let valid = scope.split_once(':').is_some_and(|(resource, action)| {
            !resource.is_empty()
                && !action.is_empty()
                && scope
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || ":_-".contains(c))
        });
        if !valid {
            return Err(IdentityError::InvalidConfig(format!(
                "escopo inválido {scope:?}, esperado recurso:ação em minúsculas"
            )));
        }
    }
    Ok(())
}

fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    OsRng.fill_bytes(&mut buf);
    hex(&buf)
}

pub fn create_api_token(
    store: &SqliteStore,
    name: &str,
    scopes: Vec<String>,
    now: &str,
) -> Result<CreatedToken> {
    if name.trim().is_empty() {
        return Err(IdentityError::InvalidConfig(
            "token precisa de nome".to_string(),
        ));
    }
    validate_scopes(&scopes)?;
    let token = format!("trama_{}", random_hex(32));
    let id = random_hex(16);
    store.create_api_token(&ApiToken {
        id: id.clone(),
        name: name.to_string(),
        token_hash: hex(&Sha256::digest(token.as_bytes())),
        scopes,
        created_at: now.to_string(),
        last_used_at: None,
        revoked_at: None,
    })?;
    Ok(CreatedToken { id, token })
}

/// Autentica e carimba o uso. Token revogado ou desconhecido: `None`, sem
/// distinguir os casos para quem chamou de fora.
pub fn authenticate_api_token(
    store: &SqliteStore,
    token: &str,
    now: &str,
) -> Result<Option<ApiTokenInfo>> {
    let hash = hex(&Sha256::digest(token.as_bytes()));
    let Some(found) = store.authenticate_api_token(&hash)? else {
        return Ok(None);
    };
    store.touch_api_token(&found.id, now)?;
    Ok(Some(found.into()))
}

pub fn list_api_tokens(store: &SqliteStore) -> Result<Vec<ApiTokenInfo>> {
    Ok(store.api_tokens()?.into_iter().map(Into::into).collect())
}

pub fn revoke_api_token(store: &SqliteStore, id: &str, now: &str) -> Result<bool> {
    Ok(store.revoke_api_token(id, now)?)
}
