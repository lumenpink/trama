//! Identidade e autenticação base do Trama (ticket #5).
//!
//! ## Por que uma crate própria
//!
//! Identidade é a fronteira onde segredo mora: chave privada ActivityPub,
//! segredo de sessão, senha e tokens. Separar em `trama-identity` mantém as
//! dependências de cripto fora do `trama-core` (domínio puro) e fora do
//! storage (que só guarda hash e chave pública), e o servidor/cliente futuros
//! consomem esta API sem conhecer formato de arquivo de segredo.
//!
//! ## Algoritmo da chave ActivityPub: RSA-2048
//!
//! Ed25519 é mais moderno, mas a compatibilidade real manda: no Fediverso de
//! hoje, a assinatura HTTP do dia a dia ainda é a draft-cavage com
//! `rsa-sha256`, e é RSA que Mastodon e companhia publicam em
//! `publicKey.publicKeyPem` e aceitam de todo mundo. Ed25519 só entra no
//! Mastodon recente via RFC 9421 (verificação), não no caminho draft-cavage
//! que os servidores menores usam. RSA-2048 com PKCS#1 v1.5 + SHA-256 é a
//! linha de base que federa com todos; uma chave Ed25519 adicional via
//! FEP-521a (`assertionMethod`) pode entrar depois, sem trocar a principal.
//! Incerteza declarada: isto foi conferido na documentação do Mastodon e em
//! guias do ecossistema em 2026-12, não contra instâncias reais — o teste de
//! verdade é o primeiro post federado (ticket #14).
//!
//! ## Onde cada segredo mora (ADR-005)
//!
//! - Chave privada AP e segredo de sessão: arquivos `0600` num diretório de
//!   segredos fora do banco e fora de qualquer diretório servido. Backup do
//!   banco não vaza identidade.
//! - Senha da operadora: só o hash Argon2id (PHC) no banco. Hash não é
//!   segredo em texto puro, e guardar no banco mantém backup/restauração
//!   coerentes; o custo do Argon2id é a defesa contra força bruta offline.
//! - Tokens de API: só o SHA-256 no banco; o token em si aparece uma vez, na
//!   criação.
//!
//! Sem Passkeys ou Micropub (ADR-006). A primitiva de
//! sessão (cookie assinado HMAC) fica pronta e testada isolada para o cliente
//! web do ticket #11. Os códigos de autorização IndieAuth (#29, SPEC-013)
//! moram em [`authcodes`]: emissão e resgate com PKCE sobre o storage.

mod authcodes;
mod keys;
mod password;
mod secrets;
mod session;
mod setup;
mod tenant;
mod tokens;

pub use authcodes::{
    issue_auth_code, pkce_s256_challenge, redeem_auth_code, verify_pkce_s256, AuthCodeGrant,
    AUTH_CODE_TTL_SECS,
};
pub use keys::ApSigner;
pub use password::{change_password, reset_password, set_initial_password, verify_password};
pub use session::SessionSigner;
pub use setup::{rotate_ap_key, setup, IdentitySetup, RotationOutcome, SetupOutcome};
pub use tenant::{create_tenant, resolve_tenant_dir, tenant_handle, CreatedTenant, TenantCreate};
pub use tokens::{
    authenticate_api_token, create_api_token, create_indieauth_token, list_api_tokens,
    revoke_api_token, ApiTokenInfo, CreatedToken,
};

use trama_core::CoreError;

/// Erro da camada de identidade. Nunca carrega segredo na mensagem.
#[derive(Debug, thiserror::Error)]
pub enum IdentityError {
    #[error(transparent)]
    Core(#[from] CoreError),

    #[error("configuração inválida: {0}")]
    InvalidConfig(String),

    #[error("conflito de identidade: {0}")]
    Conflict(String),

    #[error("segredo ausente ou ilegível: {0}")]
    Secret(String),

    #[error("criptografia: {0}")]
    Crypto(String),

    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, IdentityError>;

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok())
        .collect()
}
