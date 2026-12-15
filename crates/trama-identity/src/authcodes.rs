//! Códigos de autorização IndieAuth (ticket #29, SPEC-013), sobre a
//! tabela `auth_codes` do storage. O código em si aparece uma vez, no
//! redirect para o cliente; no banco só o SHA-256, como nos tokens
//! de API (ADR-005).
//!
//! Emissão e resgate moram aqui porque são fronteira de segredo; o
//! endpoint de autorização (servidor) só chama [`issue_auth_code`]
//! depois do consentimento, e o token endpoint (#30) vai chamar
//! [`redeem_auth_code`] para trocar o código — a primitiva já nasce
//! completa e testada nesta fatia.

use rand::rngs::OsRng;
use rand::RngCore;
use sha2::{Digest, Sha256};
use trama_storage_sqlite::{rfc3339_from_unix, unix_from_rfc3339, AuthCode, SqliteStore};

use crate::{hex, IdentityError, Result};

/// Vida do código: 10 minutos, o teto que a spec IndieAuth recomenda
/// (herdado do OAuth 2.0 §4.1.2).
pub const AUTH_CODE_TTL_SECS: i64 = 600;

/// A concessão que um resgate válido devolve: para quem o código foi
/// emitido e com quais escopos. É o que o token endpoint (#30)
/// transforma em access token (ou só no perfil, quando `scopes` está
/// vazio — fluxo de identidade).
#[derive(Debug, Clone, PartialEq)]
pub struct AuthCodeGrant {
    pub client_id: String,
    pub redirect_uri: String,
    pub scopes: Vec<String>,
}

fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    OsRng.fill_bytes(&mut buf);
    hex(&buf)
}

/// Desafio PKCE S256 de um verificador: `BASE64URL(SHA256(verifier))`
/// (RFC 7636 §4.2), sem padding.
pub fn pkce_s256_challenge(verifier: &str) -> String {
    base64url(&Sha256::digest(verifier.as_bytes()))
}

/// Confere um verificador contra o desafio gravado, comparando o
/// desafio recalculado em tempo constante (o tamanho do desafio
/// S256 é fixo, 43 — tamanho diferente já é resposta).
pub fn verify_pkce_s256(verifier: &str, challenge: &str) -> bool {
    let computed = pkce_s256_challenge(verifier);
    let (a, b) = (computed.as_bytes(), challenge.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Base64 URL-safe sem padding, para o digest de 32 bytes do S256.
/// Sem crate nova: o alfabeto é fixo e a entrada é sempre um digest.
fn base64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0] as u32,
            *chunk.get(1).unwrap_or(&0) as u32,
            *chunk.get(2).unwrap_or(&0) as u32,
        ];
        let n = (b[0] << 16) | (b[1] << 8) | b[2];
        out.push(ALPHABET[(n >> 18) as usize & 63] as char);
        out.push(ALPHABET[(n >> 12) as usize & 63] as char);
        if chunk.len() > 1 {
            out.push(ALPHABET[(n >> 6) as usize & 63] as char);
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[n as usize & 63] as char);
        }
    }
    out
}

/// Emite um código de autorização ligado a cliente, redirect,
/// escopos concedidos e desafio PKCE. Devolve o código em texto
/// puro — a única cópia, que vai no redirect e nunca é logada.
/// `client_id` e `redirect_uri` devem vir na forma normalizada que o
/// servidor validou: o resgate compara as cadeias como gravadas.
pub fn issue_auth_code(
    store: &SqliteStore,
    client_id: &str,
    redirect_uri: &str,
    scopes: Vec<String>,
    code_challenge: &str,
    now: &str,
) -> Result<String> {
    if client_id.trim().is_empty() || redirect_uri.trim().is_empty() {
        return Err(IdentityError::InvalidConfig(
            "código de autorização precisa de cliente e redirect".to_string(),
        ));
    }
    if code_challenge.trim().is_empty() {
        return Err(IdentityError::InvalidConfig(
            "código de autorização precisa de desafio PKCE".to_string(),
        ));
    }
    for scope in &scopes {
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
    let created_unix = unix_from_rfc3339(now).ok_or_else(|| {
        IdentityError::InvalidConfig(format!("instante de emissão inválido: {now}"))
    })?;
    let code = random_hex(32);
    store.create_auth_code(&AuthCode {
        code_hash: hex(&Sha256::digest(code.as_bytes())),
        client_id: client_id.to_string(),
        redirect_uri: redirect_uri.to_string(),
        scopes,
        code_challenge: code_challenge.to_string(),
        created_at: now.to_string(),
        expires_at: rfc3339_from_unix(created_unix + AUTH_CODE_TTL_SECS),
        used_at: None,
    })?;
    Ok(code)
}

/// Resgata um código: confere existência, uso, expiração, vínculo
/// (cliente e redirect idênticos aos da emissão) e PKCE. Qualquer
/// desencontro é `None`, sem distinguir o motivo para quem chama —
/// como [`crate::authenticate_api_token`].
///
/// O primeiro resgate **consome** o código antes das conferências:
/// tentativa errada queima o código, e reuso é impossível mesmo com
/// o verificador certo depois. É a postura anti-força-bruta do
/// OAuth 2.0 Security BCP para códigos vazados.
pub fn redeem_auth_code(
    store: &SqliteStore,
    code: &str,
    client_id: &str,
    redirect_uri: &str,
    code_verifier: &str,
    now: &str,
) -> Result<Option<AuthCodeGrant>> {
    let code_hash = hex(&Sha256::digest(code.as_bytes()));
    let Some(record) = store.auth_code_by_hash(&code_hash)? else {
        return Ok(None);
    };
    if record.used_at.is_some() {
        return Ok(None);
    }
    if !store.mark_auth_code_used(&code_hash, now)? {
        return Ok(None);
    }
    let (Some(now_unix), Some(expires_unix)) = (
        unix_from_rfc3339(now),
        unix_from_rfc3339(&record.expires_at),
    ) else {
        return Ok(None);
    };
    if now_unix >= expires_unix {
        return Ok(None);
    }
    if record.client_id != client_id || record.redirect_uri != redirect_uri {
        return Ok(None);
    }
    if !verify_pkce_s256(code_verifier, &record.code_challenge) {
        return Ok(None);
    }
    Ok(Some(AuthCodeGrant {
        client_id: record.client_id,
        redirect_uri: record.redirect_uri,
        scopes: record.scopes,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Vetor de teste do RFC 7636, apêndice B.
    const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
    const NOW: &str = "2026-12-14T12:00:00Z";

    #[test]
    fn pkce_s256_bate_com_o_vetor_do_rfc7636() {
        assert_eq!(pkce_s256_challenge(VERIFIER), CHALLENGE);
        assert!(verify_pkce_s256(VERIFIER, CHALLENGE));
        assert!(!verify_pkce_s256("outro-verificador-qualquer", CHALLENGE));
        assert!(!verify_pkce_s256(VERIFIER, "curto"));
    }

    #[test]
    fn emitir_e_resgatar_uma_unica_vez() {
        let store = SqliteStore::open_in_memory().unwrap();
        let code = issue_auth_code(
            &store,
            "https://cliente.exemplo/",
            "https://cliente.exemplo/callback",
            vec!["post:write".to_string()],
            CHALLENGE,
            NOW,
        )
        .unwrap();
        let grant = redeem_auth_code(
            &store,
            &code,
            "https://cliente.exemplo/",
            "https://cliente.exemplo/callback",
            VERIFIER,
            NOW,
        )
        .unwrap()
        .expect("resgate válido");
        assert_eq!(grant.scopes, vec!["post:write"]);
        let again = redeem_auth_code(
            &store,
            &code,
            "https://cliente.exemplo/",
            "https://cliente.exemplo/callback",
            VERIFIER,
            NOW,
        )
        .unwrap();
        assert!(again.is_none());
    }

    #[test]
    fn codigo_desconhecido_nao_resgata() {
        let store = SqliteStore::open_in_memory().unwrap();
        let grant = redeem_auth_code(
            &store,
            "codigo-que-nao-existe",
            "https://cliente.exemplo/",
            "https://cliente.exemplo/callback",
            VERIFIER,
            NOW,
        )
        .unwrap();
        assert!(grant.is_none());
    }
}
