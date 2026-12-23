//! CLI mínima de identidade, para bootstrap antes de existir servidor.
//!
//! Configuração por ambiente, segredo nunca em argumento (argumento aparece
//! em `ps`): `TRAMA_DB`, `TRAMA_SECRETS_DIR`, `TRAMA_HANDLE`, `TRAMA_BASE_URL`,
//! `TRAMA_DISPLAY_NAME`, `TRAMA_PASSWORD`, `TRAMA_NEW_PASSWORD`.
//!
//! Comandos: `setup`, `rotate-key`, `password-change`, `password-reset`,
//! `token-create <nome> <escopo,escopo>`, `token-list`, `token-revoke <id>`.
//!
//! Modo condomínio (#54, SPEC-023, ADR-007): com `TRAMA_TENANTS_DIR`
//! (ou `--tenants-dir` antes do comando), os comandos miram o
//! tenant escolhido por `TRAMA_TENANT`/`--tenant` — banco e
//! segredos são os da pasta dele, `<raiz>/<domínio>/`. O comando
//! `tenant-create <domínio>` cria um tenant novo nessa raiz,
//! materializando a pasta e rodando o setup dentro dela. Raiz
//! de tenants não combina com `TRAMA_DB`/`TRAMA_SECRETS_DIR`
//! (configuração ambígua), como no servidor.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use trama_identity::{
    change_password, create_api_token, create_tenant, list_api_tokens, reset_password,
    resolve_tenant_dir, revoke_api_token, rotate_ap_key, setup, tenant_handle, IdentitySetup,
    TenantCreate,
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

/// O alvo de um comando: de onde nascem banco e segredos.
/// `tenant_dir`/`domain` estão presentes no modo condomínio,
/// para o `setup` derivar handle e base_url do layout.
struct Target {
    db: PathBuf,
    secrets_dir: PathBuf,
    tenant_dir: Option<PathBuf>,
    domain: Option<String>,
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // Opções globais do modo condomínio, antes do comando, com
    // precedência sobre o ambiente — como no servidor.
    let mut tenants_dir = std::env::var("TRAMA_TENANTS_DIR").map(PathBuf::from).ok();
    let mut tenant_name = std::env::var("TRAMA_TENANT").ok();
    let mut idx = 0;
    while idx < args.len() {
        match args[idx].as_str() {
            "--tenants-dir" => {
                idx += 1;
                tenants_dir = args.get(idx).map(PathBuf::from);
                if tenants_dir.is_none() {
                    return Err("--tenants-dir pede o caminho da raiz de tenants".to_string());
                }
            }
            "--tenant" => {
                idx += 1;
                tenant_name = args.get(idx).cloned();
                if tenant_name.is_none() {
                    return Err("--tenant pede o domínio do tenant".to_string());
                }
            }
            _ => break,
        }
        idx += 1;
    }
    let args = &args[idx..];
    let command = args.first().map(String::as_str).unwrap_or("");
    let now = now_rfc3339();

    // Raiz de tenants combinada com os caminhos de um domínio
    // só é configuração ambígua — erro nomeado, nunca
    // precedência silenciosa (o mesmo desencontro do servidor).
    if tenants_dir.is_some()
        && (std::env::var_os("TRAMA_DB").is_some()
            || std::env::var_os("TRAMA_SECRETS_DIR").is_some())
    {
        return Err("configuração ambígua: TRAMA_TENANTS_DIR não combina com \
                    TRAMA_DB nem TRAMA_SECRETS_DIR"
            .to_string());
    }

    if command == "tenant-create" {
        let root = tenants_dir.ok_or(
            "tenant-create exige TRAMA_TENANTS_DIR ou --tenants-dir \
             (criar tenant é ato do modo condomínio)",
        )?;
        let domain = args.get(1).ok_or("uso: tenant-create <domínio>")?;
        let created = create_tenant(
            &root,
            domain,
            &TenantCreate {
                handle: env("TRAMA_HANDLE")?,
                display_name: std::env::var("TRAMA_DISPLAY_NAME").ok(),
            },
            std::env::var("TRAMA_PASSWORD").ok().as_deref(),
            &now,
        )
        .map_err(|err| err.to_string())?;
        println!(
            "tenant criado: {} ({}) — identidade @{} ({})",
            created.domain,
            created.dir.display(),
            created.profile.handle,
            created.profile.ap_key_id.as_deref().unwrap_or("")
        );
        return Ok(());
    }

    // De onde nascem banco e segredos: da pasta do tenant
    // escolhido, quando a raiz de tenants está configurada
    // (SPEC-023); das variáveis de sempre, no modo de um
    // domínio só.
    let target = match &tenants_dir {
        Some(root) => {
            let dir =
                resolve_tenant_dir(root, tenant_name.as_deref()).map_err(|err| err.to_string())?;
            let domain = dir
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default()
                .to_string();
            Target {
                db: dir.join("trama.db"),
                secrets_dir: dir.join("secrets"),
                tenant_dir: Some(dir),
                domain: Some(domain),
            }
        }
        None => {
            if tenant_name.is_some() {
                return Err(
                    "TRAMA_TENANT/--tenant exige TRAMA_TENANTS_DIR/--tenants-dir".to_string(),
                );
            }
            Target {
                db: PathBuf::from(env("TRAMA_DB")?),
                secrets_dir: PathBuf::from(env("TRAMA_SECRETS_DIR")?),
                tenant_dir: None,
                domain: None,
            }
        }
    };
    let store = SqliteStore::open(&target.db).map_err(|err| err.to_string())?;
    let secrets_dir = target.secrets_dir;

    match command {
        "setup" => {
            // No modo tenant, o layout já sabe o handle (o do
            // tenant.toml) e a base (o domínio): ambiente
            // explícito vence o derivado, como em qualquer
            // configuração.
            let handle = match std::env::var("TRAMA_HANDLE") {
                Ok(handle) => handle,
                Err(_) => match &target.tenant_dir {
                    Some(dir) => tenant_handle(dir).ok_or_else(|| {
                        format!(
                            "handle não encontrado no tenant.toml de {}; defina TRAMA_HANDLE",
                            dir.display()
                        )
                    })?,
                    None => return Err("variável TRAMA_HANDLE não definida".to_string()),
                },
            };
            let base_url = match std::env::var("TRAMA_BASE_URL") {
                Ok(base_url) => base_url,
                Err(_) => match &target.domain {
                    Some(domain) => format!("https://{domain}"),
                    None => return Err("variável TRAMA_BASE_URL não definida".to_string()),
                },
            };
            let outcome = setup(
                &store,
                &secrets_dir,
                &IdentitySetup {
                    handle,
                    display_name: std::env::var("TRAMA_DISPLAY_NAME").ok(),
                    summary: None,
                    base_url,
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
        "password-reset" => {
            // Recuperação (SPEC-023): a nova vem de TRAMA_PASSWORD,
            // sem pedir a atual — que é justamente a que se perdeu.
            reset_password(&store, &env("TRAMA_PASSWORD")?, &now)
                .map_err(|err| err.to_string())?;
            println!("senha redefinida");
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
                "uso: trama-identity [--tenants-dir <raiz>] [--tenant <domínio>] \
                 <setup|rotate-key|password-change|password-reset|token-create|token-list|token-revoke|tenant-create>"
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
