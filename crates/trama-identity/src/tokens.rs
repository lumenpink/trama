//! Tokens de API com escopo, sobre a tabela `api_tokens` do storage.
//! O token em si aparece uma vez, na criação; no banco só o SHA-256.

use rand::rngs::OsRng;
use rand::RngCore;
use sha2::{Digest, Sha256};
use trama_storage_sqlite::{ApiToken, SqliteStore, TOKEN_ORIGIN_API, TOKEN_ORIGIN_INDIEAUTH};

use crate::{hex, IdentityError, Result};

/// Token recém-criado. `token` é a única cópia em texto puro: mostrar uma
/// vez para a operadora e nunca logar.
#[derive(Debug, Clone, PartialEq)]
pub struct CreatedToken {
    pub id: String,
    pub token: String,
}

/// Token como ele pode ser listado: sem hash, sem segredo.
/// `origin` diz quem emitiu (`api` ou `indieauth`, constantes do
/// storage) e `client_id` é a URL do cliente IndieAuth — `None`
/// para token de API, que não nasceu de cliente nenhum.
#[derive(Debug, Clone, PartialEq)]
pub struct ApiTokenInfo {
    pub id: String,
    pub name: String,
    pub scopes: Vec<String>,
    pub created_at: String,
    pub last_used_at: Option<String>,
    pub revoked_at: Option<String>,
    pub origin: String,
    pub client_id: Option<String>,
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
            origin: token.origin,
            client_id: token.client_id,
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
    create_token(store, name, scopes, TOKEN_ORIGIN_API, None, now)
}

/// Access token IndieAuth (ticket #30, SPEC-014): nasce da troca do
/// código de autorização, no mesmo cofre dos tokens de API, marcado
/// com a origem e o cliente que o pediu. O nome deriva do cliente
/// para a listagem da operadora contar a história. Escopo vazio é
/// recusa: fluxo de identidade não emite token (quem chama decide
/// isso antes, respondendo só o `me`).
pub fn create_indieauth_token(
    store: &SqliteStore,
    client_id: &str,
    scopes: Vec<String>,
    now: &str,
) -> Result<CreatedToken> {
    if client_id.trim().is_empty() {
        return Err(IdentityError::InvalidConfig(
            "token IndieAuth precisa do cliente".to_string(),
        ));
    }
    let name = format!("indieauth:{client_id}");
    create_token(
        store,
        &name,
        scopes,
        TOKEN_ORIGIN_INDIEAUTH,
        Some(client_id),
        now,
    )
}

fn create_token(
    store: &SqliteStore,
    name: &str,
    scopes: Vec<String>,
    origin: &str,
    client_id: Option<&str>,
    now: &str,
) -> Result<CreatedToken> {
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
        origin: origin.to_string(),
        client_id: client_id.map(str::to_string),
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

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: &str = "2026-12-14T12:00:00Z";

    #[test]
    fn token_indieauth_mora_no_mesmo_cofre_com_origem_e_cliente() {
        let store = SqliteStore::open_in_memory().unwrap();
        let created = create_indieauth_token(
            &store,
            "https://cliente.exemplo/",
            vec!["post:write".to_string()],
            NOW,
        )
        .unwrap();
        let info = authenticate_api_token(&store, &created.token, NOW)
            .unwrap()
            .expect("token indieauth autentica");
        assert_eq!(info.origin, TOKEN_ORIGIN_INDIEAUTH);
        assert_eq!(info.client_id.as_deref(), Some("https://cliente.exemplo/"));
        assert_eq!(info.name, "indieauth:https://cliente.exemplo/");
        assert_eq!(info.scopes, vec!["post:write"]);

        // O de API ao lado, sem cliente, e a revogação é a mesma via.
        let api = create_api_token(&store, "cli", vec!["media:upload".to_string()], NOW).unwrap();
        let info = authenticate_api_token(&store, &api.token, NOW)
            .unwrap()
            .expect("token de api autentica");
        assert_eq!(info.origin, TOKEN_ORIGIN_API);
        assert!(info.client_id.is_none());
        assert!(revoke_api_token(&store, &created.id, NOW).unwrap());
        assert!(
            authenticate_api_token(&store, &created.token, NOW)
                .unwrap()
                .is_none(),
            "revogado não autentica"
        );
    }

    #[test]
    fn token_indieauth_sem_escopo_e_recusado() {
        let store = SqliteStore::open_in_memory().unwrap();
        let result = create_indieauth_token(&store, "https://cliente.exemplo/", vec![], NOW);
        assert!(result.is_err(), "identidade não emite access token");
    }
}
