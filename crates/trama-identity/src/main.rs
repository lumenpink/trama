//! CLI mínima de identidade, para bootstrap antes de existir servidor.
//!
//! Configuração por ambiente, segredo nunca em argumento (argumento aparece
//! em `ps`): `TRAMA_DB`, `TRAMA_SECRETS_DIR`, `TRAMA_HANDLE`, `TRAMA_BASE_URL`,
//! `TRAMA_DISPLAY_NAME`, `TRAMA_PASSWORD`, `TRAMA_NEW_PASSWORD`.
//!
//! Comandos: `setup`, `rotate-key`, `password-change`, `token-create <nome>
//! <escopo,escopo>`, `token-list`, `token-revoke <id>`.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use trama_identity::{
    change_password, create_api_token, list_api_tokens, revoke_api_token, rotate_ap_key, setup,
    IdentitySetup,
};
use trama_storage_sqlite::SqliteStore;

fn env(name: &str) -> Result<String, String> {
    std::env::var(name).map_err(|_| format!("variável {name} não definida"))
}

fn now_rfc3339() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86_400);
    let day_secs = secs.rem_euclid(86_400);
    let (hour, minute, second) = (day_secs / 3600, (day_secs % 3600) / 60, day_secs % 60);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let command = args.first().map(String::as_str).unwrap_or("");
    let store = SqliteStore::open(env("TRAMA_DB")?).map_err(|err| err.to_string())?;
    let secrets_dir = PathBuf::from(env("TRAMA_SECRETS_DIR")?);
    let now = now_rfc3339();

    match command {
        "setup" => {
            let outcome = setup(
                &store,
                &secrets_dir,
                &IdentitySetup {
                    handle: env("TRAMA_HANDLE")?,
                    display_name: std::env::var("TRAMA_DISPLAY_NAME").ok(),
                    summary: None,
                    base_url: env("TRAMA_BASE_URL")?,
                },
                std::env::var("TRAMA_PASSWORD").ok().as_deref(),
                &now,
            )
            .map_err(|err| err.to_string())?;
            println!(
                "{} identidade @{} ({})",
                if outcome.created {
                    "criada"
                } else {
                    "já existia, nada tocado:"
                },
                outcome.profile.handle,
                outcome.profile.ap_key_id.as_deref().unwrap_or("")
            );
        }
        "rotate-key" => {
            let outcome =
                rotate_ap_key(&store, &secrets_dir, &now).map_err(|err| err.to_string())?;
            println!(
                "chave rotacionada: {} -> {} (antiga arquivada em {})",
                outcome.old_fingerprint, outcome.new_fingerprint, outcome.archived_key_file
            );
        }
        "password-change" => {
            change_password(
                &store,
                &env("TRAMA_PASSWORD")?,
                &env("TRAMA_NEW_PASSWORD")?,
                &now,
            )
            .map_err(|err| err.to_string())?;
            println!("senha trocada");
        }
        "token-create" => {
            let name = args.get(1).ok_or("uso: token-create <nome> <escopo,escopo>")?;
            let scopes: Vec<String> = args
                .get(2)
                .ok_or("uso: token-create <nome> <escopo,escopo>")?
                .split(',')
                .map(|scope| scope.trim().to_string())
                .collect();
            let created =
                create_api_token(&store, name, scopes, &now).map_err(|err| err.to_string())?;
            println!("id: {}", created.id);
            println!("token (mostrado uma vez, guarde agora): {}", created.token);
        }
        "token-list" => {
            for token in list_api_tokens(&store).map_err(|err| err.to_string())? {
                println!(
                    "{}  {}  origem={}  escopos={}  criado={}  {}",
                    token.id,
                    token.name,
                    token.origin,
                    token.scopes.join(","),
                    token.created_at,
                    if token.revoked_at.is_some() {
                        "REVOGADO"
                    } else {
                        "ativo"
                    }
                );
            }
        }
        "token-revoke" => {
            let id = args.get(1).ok_or("uso: token-revoke <id>")?;
            let revoked =
                revoke_api_token(&store, id, &now).map_err(|err| err.to_string())?;
            println!("{}", if revoked { "revogado" } else { "nada revogado (id desconhecido ou já revogado)" });
        }
        _ => {
            return Err(
                "uso: trama-identity <setup|rotate-key|password-change|token-create|token-list|token-revoke>"
                    .to_string(),
            )
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("erro: {err}");
            ExitCode::FAILURE
        }
    }
}
