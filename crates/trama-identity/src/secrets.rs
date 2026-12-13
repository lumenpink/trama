//! Arquivos de segredo: escrita atômica com permissão `0600`, diretório
//! `0700`, falha fechada se a permissão afrouxar.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use crate::{IdentityError, Result};

pub const AP_PRIVATE_KEY_FILE: &str = "ap-private-key.pem";
pub const SESSION_SECRET_FILE: &str = "session-secret.hex";

/// Garante o diretório de segredos com `0700`. Se já existe com permissão
/// mais aberta, aperta em vez de seguir exposto.
pub fn ensure_secrets_dir(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir)?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

/// Escreve segredo atomicamente (temporário `0600` + rename), para nunca
/// existir arquivo de segredo legível por outras contas, nem pela metade.
pub fn write_secret(dir: &Path, name: &str, contents: &[u8]) -> Result<PathBuf> {
    ensure_secrets_dir(dir)?;
    let tmp = dir.join(format!(".{name}.tmp"));
    {
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        file.write_all(contents)?;
        file.sync_all()?;
    }
    let path = dir.join(name);
    fs::rename(&tmp, &path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    Ok(path)
}

/// Lê segredo recusando arquivo com permissão mais aberta que `0600`:
/// segredo exposto é incidente, não detalhe para ignorar em silêncio.
pub fn read_secret(dir: &Path, name: &str) -> Result<Option<Vec<u8>>> {
    let path = dir.join(name);
    let meta = match fs::metadata(&path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err.into()),
    };
    let mode = meta.permissions().mode() & 0o777;
    if mode & 0o077 != 0 {
        return Err(IdentityError::Secret(format!(
            "{} está com permissão {mode:o}, esperado 600; corrija antes de seguir",
            path.display()
        )));
    }
    Ok(Some(fs::read(&path)?))
}

pub fn secret_exists(dir: &Path, name: &str) -> bool {
    dir.join(name).exists()
}
