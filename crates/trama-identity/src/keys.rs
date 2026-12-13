//! Par de chaves ActivityPub (RSA-2048) e o [`Signer`] do core sobre ele.

use std::future::Future;
use std::path::Path;

use rand::rngs::OsRng;
use rsa::pkcs1v15::{Signature, SigningKey, VerifyingKey};
use rsa::pkcs8::{
    DecodePrivateKey, DecodePublicKey, EncodePrivateKey, EncodePublicKey, LineEnding,
};
use rsa::signature::{SignatureEncoding as _, Signer as _, Verifier as _};
use rsa::{RsaPrivateKey, RsaPublicKey};
use sha2::{Digest, Sha256};
use trama_core::ports::{Signer, SigningAlgorithm};
use trama_core::CoreError;

use crate::secrets::{read_secret, AP_PRIVATE_KEY_FILE};
use crate::{hex, IdentityError, Result};

/// Tamanho da chave AP. 2048 é o que o Fediverso inteiro aceita sem
/// reclamar e o que as instâncias publicam; maior só encarece assinar.
pub const AP_KEY_BITS: usize = 2048;

/// Gera um par novo. Retorna (chave privada, PEM pública SPKI).
pub fn generate_ap_keypair() -> Result<(RsaPrivateKey, String)> {
    let private = RsaPrivateKey::new(&mut OsRng, AP_KEY_BITS)
        .map_err(|err| IdentityError::Crypto(format!("gerar chave RSA: {err}")))?;
    let public_pem = public_key_pem(&RsaPublicKey::from(&private))?;
    Ok((private, public_pem))
}

pub fn public_key_pem(public: &RsaPublicKey) -> Result<String> {
    public
        .to_public_key_pem(LineEnding::LF)
        .map_err(|err| IdentityError::Crypto(format!("codificar chave pública: {err}")))
}

pub fn private_key_pem(private: &RsaPrivateKey) -> Result<String> {
    private
        .to_pkcs8_pem(LineEnding::LF)
        .map(|pem| pem.to_string())
        .map_err(|err| IdentityError::Crypto(format!("codificar chave privada: {err}")))
}

pub fn parse_private_key_pem(pem: &str) -> Result<RsaPrivateKey> {
    RsaPrivateKey::from_pkcs8_pem(pem)
        .map_err(|err| IdentityError::Secret(format!("chave privada ilegível: {err}")))
}

/// Impressão digital curta da chave pública, para o diário de identidade e
/// para a operadora conferir rotação sem colar PEM em log.
pub fn public_key_fingerprint(public_pem: &str) -> String {
    hex(&Sha256::digest(public_pem.as_bytes()))[..16].to_string()
}

/// Assinante ActivityPub: implementa o [`Signer`] do core para
/// `RsaSha256` e recusa qualquer outro algoritmo em vez de assinar errado.
#[derive(Clone)]
pub struct ApSigner {
    key_id: String,
    private: RsaPrivateKey,
    public_pem: String,
}

impl ApSigner {
    pub fn new(key_id: String, private: RsaPrivateKey) -> Result<Self> {
        let public_pem = public_key_pem(&RsaPublicKey::from(&private))?;
        Ok(Self {
            key_id,
            private,
            public_pem,
        })
    }

    /// Carrega do arquivo de segredo `0600`. A variável de ambiente
    /// `TRAMA_AP_PRIVATE_KEY_PEM`, se presente, tem precedência (deploy sem
    /// arquivo, ex.: EnvironmentFile do systemd já resolve o arquivo; a env
    /// é para quem injeta segredo por outro caminho).
    pub fn load(key_id: String, secrets_dir: &Path) -> Result<Self> {
        if let Ok(pem) = std::env::var("TRAMA_AP_PRIVATE_KEY_PEM") {
            if !pem.trim().is_empty() {
                return Self::new(key_id, parse_private_key_pem(&pem)?);
            }
        }
        let bytes = read_secret(secrets_dir, AP_PRIVATE_KEY_FILE)?.ok_or_else(|| {
            IdentityError::Secret(format!(
                "chave privada AP não encontrada em {}",
                secrets_dir.display()
            ))
        })?;
        let pem = String::from_utf8(bytes)
            .map_err(|_| IdentityError::Secret("chave privada AP não é UTF-8".to_string()))?;
        Self::new(key_id, parse_private_key_pem(&pem)?)
    }

    pub fn key_id(&self) -> &str {
        &self.key_id
    }

    pub fn public_key_pem(&self) -> &str {
        &self.public_pem
    }
}

impl Signer for ApSigner {
    fn sign(
        &self,
        key_id: &str,
        algo: SigningAlgorithm,
        payload: &[u8],
    ) -> impl Future<Output = std::result::Result<Vec<u8>, CoreError>> + Send {
        let result = (|| {
            if algo != SigningAlgorithm::RsaSha256 {
                return Err(CoreError::Signing(format!(
                    "ApSigner só assina rsa_sha256, não {algo:?}"
                )));
            }
            if key_id != self.key_id {
                return Err(CoreError::NotFound(format!("chave {key_id}")));
            }
            let signing = SigningKey::<Sha256>::new(self.private.clone());
            Ok(signing.sign(payload).to_vec())
        })();
        async move { result }
    }

    /// `public_key` aqui são os bytes do PEM SPKI, que é como a chave mora
    /// no documento do actor remoto. Assinatura adulterada é `Ok(false)`;
    /// chave ilegível é erro, para não confundir os dois casos.
    fn verify(
        &self,
        public_key: &[u8],
        algo: SigningAlgorithm,
        payload: &[u8],
        signature: &[u8],
    ) -> impl Future<Output = std::result::Result<bool, CoreError>> + Send {
        let result = (|| {
            if algo != SigningAlgorithm::RsaSha256 {
                return Err(CoreError::Signing(format!(
                    "ApSigner só verifica rsa_sha256, não {algo:?}"
                )));
            }
            let pem = std::str::from_utf8(public_key)
                .map_err(|_| CoreError::Signing("chave pública não é PEM UTF-8".to_string()))?;
            let public = RsaPublicKey::from_public_key_pem(pem)
                .map_err(|err| CoreError::Signing(format!("chave pública ilegível: {err}")))?;
            let signature = Signature::try_from(signature)
                .map_err(|err| CoreError::Signing(format!("assinatura malformada: {err}")))?;
            Ok(VerifyingKey::<Sha256>::new(public)
                .verify(payload, &signature)
                .is_ok())
        })();
        async move { result }
    }

    fn public_key(
        &self,
        key_id: &str,
    ) -> impl Future<Output = std::result::Result<Vec<u8>, CoreError>> + Send {
        let result = if key_id == self.key_id {
            Ok(self.public_pem.clone().into_bytes())
        } else {
            Err(CoreError::NotFound(format!("chave {key_id}")))
        };
        async move { result }
    }
}
