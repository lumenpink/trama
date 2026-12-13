//! Primitiva de sessão para o cliente web futuro (#11): token assinado com
//! HMAC-SHA256, para ir em cookie HttpOnly/Secure/SameSite=Lax. Aqui só a
//! primitiva isolada e testada; cookie, login e rate-limit são do cliente.

use std::path::Path;

use hmac::{Hmac, Mac};
use rand::rngs::OsRng;
use rand::RngCore;
use sha2::Sha256;

use crate::secrets::{read_secret, write_secret, SESSION_SECRET_FILE};
use crate::{hex, unhex, IdentityError, Result};

type HmacSha256 = Hmac<Sha256>;

#[derive(Clone)]
pub struct SessionSigner {
    secret: Vec<u8>,
}

impl SessionSigner {
    pub fn from_secret(secret: Vec<u8>) -> Result<Self> {
        if secret.len() < 32 {
            return Err(IdentityError::InvalidConfig(
                "segredo de sessão precisa de pelo menos 32 bytes".to_string(),
            ));
        }
        Ok(Self { secret })
    }

    /// Carrega o segredo do arquivo `0600`, gerando na primeira vez.
    /// Rotacionar o arquivo invalida todas as sessões — é o botão de pânico.
    pub fn load_or_create(secrets_dir: &Path) -> Result<Self> {
        if let Some(bytes) = read_secret(secrets_dir, SESSION_SECRET_FILE)? {
            let text = String::from_utf8(bytes)
                .map_err(|_| IdentityError::Secret("segredo de sessão não é UTF-8".to_string()))?;
            let secret = unhex(text.trim()).ok_or_else(|| {
                IdentityError::Secret("segredo de sessão não é hexadecimal".to_string())
            })?;
            return Self::from_secret(secret);
        }
        let mut secret = vec![0u8; 32];
        OsRng.fill_bytes(&mut secret);
        write_secret(
            secrets_dir,
            SESSION_SECRET_FILE,
            format!("{}\n", hex(&secret)).as_bytes(),
        )?;
        Self::from_secret(secret)
    }

    /// Emite `v1.<expira_unix>.<sujeito_hex>.<hmac_hex>`.
    pub fn issue(&self, subject: &str, expires_at_unix: i64) -> String {
        let payload = format!("v1.{expires_at_unix}.{}", hex(subject.as_bytes()));
        format!("{payload}.{}", hex(&self.mac(payload.as_bytes())))
    }

    /// Devolve o sujeito se a assinatura confere e não expirou.
    /// Comparação do HMAC em tempo constante via `verify_slice`.
    pub fn verify(&self, token: &str, now_unix: i64) -> Option<String> {
        let (payload, mac_hex) = token.rsplit_once('.')?;
        let mac = unhex(mac_hex)?;
        let mut verifier = HmacSha256::new_from_slice(&self.secret).ok()?;
        verifier.update(payload.as_bytes());
        verifier.verify_slice(&mac).ok()?;

        let mut parts = payload.split('.');
        if parts.next()? != "v1" {
            return None;
        }
        let expires: i64 = parts.next()?.parse().ok()?;
        if now_unix >= expires {
            return None;
        }
        let subject = unhex(parts.next()?)?;
        if parts.next().is_some() {
            return None;
        }
        String::from_utf8(subject).ok()
    }

    /// Token CSRF derivado da sessão (cliente web, #11): HMAC sobre o
    /// token de sessão com domínio próprio. Nada novo é guardado — quem
    /// tem a sessão deriva, quem não tem não forja; trocar a sessão
    /// (novo login) troca o token junto.
    pub fn csrf_token(&self, session_token: &str) -> String {
        hex(&self.mac(format!("csrf.{session_token}").as_bytes()))
    }

    /// Confere um token CSRF contra a sessão apresentada, em tempo
    /// constante via `verify_slice`.
    pub fn verify_csrf(&self, session_token: &str, csrf_token: &str) -> bool {
        let Some(mac) = unhex(csrf_token) else {
            return false;
        };
        let mut verifier = HmacSha256::new_from_slice(&self.secret)
            .expect("HMAC aceita chave de qualquer tamanho");
        verifier.update(format!("csrf.{session_token}").as_bytes());
        verifier.verify_slice(&mac).is_ok()
    }

    fn mac(&self, payload: &[u8]) -> Vec<u8> {
        let mut mac = HmacSha256::new_from_slice(&self.secret)
            .expect("HMAC aceita chave de qualquer tamanho");
        mac.update(payload);
        mac.finalize().into_bytes().to_vec()
    }
}
