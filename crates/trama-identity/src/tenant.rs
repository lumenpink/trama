//! Criação e endereçamento de tenants (ticket #54, SPEC-023,
//! ADR-007): a porta de entrada do condomínio, na biblioteca de
//! identidade — onde o `setup` já vive.
//!
//! Criar um tenant é **materializar a pasta do layout
//! (SPEC-020) e rodar o setup de identidade existente dentro
//! dela**: nenhum mecanismo novo de chaves, senha ou segredos.
//! Operar um tenant é apontar os comandos de sempre para a
//! pasta dele: um alvo só por execução, como sempre houve — o
//! isolamento entre tenants é consequência do endereço.
//!
//! O contrato com o servidor é o **formato** do layout,
//! especificado na SPEC-020; a descoberta completa, com
//! validação de todos os tenants na partida, é do servidor
//! (`trama_server::tenant`). A direção das dependências não
//! inverte: quem consome a identidade é o servidor, não o
//! contrário — por isso a regra de domínio válido e a leitura
//! do `handle` aparecem aqui na forma mínima que a CLI precisa.

use std::fs;
use std::path::{Path, PathBuf};

use trama_storage_sqlite::{ActorProfile, SqliteStore};

use crate::secrets::ensure_secrets_dir;
use crate::setup::{setup, IdentitySetup};
use crate::{IdentityError, Result};

/// Dados públicos do tenant a criar. Segredo nenhum entra
/// aqui: a senha inicial chega pelo parâmetro de
/// [`create_tenant`], vinda do ambiente, como no `setup`.
#[derive(Debug, Clone, PartialEq)]
pub struct TenantCreate {
    /// Identidade curta do domínio (a mesma do perfil).
    pub handle: String,
    /// Nome de exibição do domínio; sem ele, vale o do perfil.
    pub display_name: Option<String>,
}

/// O tenant recém-criado: domínio, pasta e o perfil que o
/// setup gravou nela.
#[derive(Debug, Clone, PartialEq)]
pub struct CreatedTenant {
    pub domain: String,
    /// A pasta do tenant — a unidade portável inteira.
    pub dir: PathBuf,
    pub profile: ActorProfile,
}

/// O nome é um domínio válido? A mesma regra da SPEC-020:
/// rótulos de letras/dígitos/hífen separados por ponto, ao
/// menos um ponto, nenhum rótulo vazio nem começando/terminando
/// em hífen.
fn valid_domain(name: &str) -> bool {
    if name.is_empty() || name.len() > 253 || !name.contains('.') {
        return false;
    }
    name.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    })
}

/// Escapa um valor como string básica TOML (aspas duplas), para
/// o `tenant.toml` que a criação escreve.
fn toml_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if (ch as u32) < 0x20 => out.push_str(&format!("\\u{:04X}", ch as u32)),
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}

/// O `tenant.toml` de um tenant criado pela CLI: handle, nome
/// quando dado, e a trava `domain` — tenant criado já nasce
/// travado contra cópia de pasta esquecida (SPEC-020).
fn tenant_toml(domain: &str, config: &TenantCreate) -> String {
    let mut text = format!("handle = {}\n", toml_string(&config.handle));
    if let Some(name) = &config.display_name {
        text.push_str(&format!("display_name = {}\n", toml_string(name)));
    }
    text.push_str(&format!("domain = {}\n", toml_string(domain)));
    text
}

/// Cria um tenant na raiz: materializa a pasta no layout da
/// SPEC-020 e roda o [`setup`] existente dentro dela, com
/// `base_url` derivada do domínio (`https://<domínio>` — no
/// condomínio o domínio é a identidade, ADR-007).
///
/// Falha fechada, tudo nomeado:
///
/// - Domínio inválido é recusado antes de tocar o disco.
/// - Pasta já existente é recusa: a criação não adota nem
///   sobrescreve um tenant que já nasceu.
/// - Qualquer falha depois de criar a pasta a remove: não
///   sobra tenant pela metade para a descoberta da partida
///   derrubar sem dizer de quem é a culpa.
pub fn create_tenant(
    root: &Path,
    domain: &str,
    config: &TenantCreate,
    password: Option<&str>,
    now: &str,
) -> Result<CreatedTenant> {
    if !valid_domain(domain) {
        return Err(IdentityError::InvalidConfig(format!(
            "domínio inválido: '{domain}' (rótulos de letras minúsculas, dígitos e hífen \
             separados por ponto, ao menos um ponto)"
        )));
    }
    if config.handle.trim().is_empty() {
        return Err(IdentityError::InvalidConfig(
            "handle do tenant não pode ser vazio".to_string(),
        ));
    }
    let dir = root.join(domain);
    if dir.exists() {
        return Err(IdentityError::Conflict(format!(
            "tenant '{domain}' já existe em {}; criação não adota nem sobrescreve — \
             opere o tenant existente ou remova a pasta manualmente",
            dir.display()
        )));
    }
    // Criar a pasta do tenant cria a raiz junto, se ela ainda
    // não existe: o primeiro tenant é o bootstrap do condomínio.
    fs::create_dir_all(&dir)?;
    let created = materialize(&dir, domain, config, password, now);
    if created.is_err() {
        let _ = fs::remove_dir_all(&dir);
    }
    created
}

/// Os passos dentro da pasta já criada, na ordem do layout:
/// mídia, segredos `0700`, `tenant.toml`, banco migrado e o
/// setup de identidade.
fn materialize(
    dir: &Path,
    domain: &str,
    config: &TenantCreate,
    password: Option<&str>,
    now: &str,
) -> Result<CreatedTenant> {
    fs::create_dir_all(dir.join("media"))?;
    ensure_secrets_dir(&dir.join("secrets"))?;
    fs::write(dir.join("tenant.toml"), tenant_toml(domain, config))?;
    let store = SqliteStore::open(dir.join("trama.db"))?;
    let outcome = setup(
        &store,
        &dir.join("secrets"),
        &IdentitySetup {
            handle: config.handle.clone(),
            display_name: config.display_name.clone(),
            summary: None,
            base_url: format!("https://{domain}"),
        },
        password,
        now,
    )?;
    Ok(CreatedTenant {
        domain: domain.to_string(),
        dir: dir.to_path_buf(),
        profile: outcome.profile,
    })
}

/// Os domínios com pasta na raiz, ordenados. Arquivos soltos
/// não são tenants; pasta é candidata, como na descoberta.
fn tenant_domains(root: &Path) -> Result<Vec<String>> {
    let mut domains = Vec::new();
    let entries = fs::read_dir(root).map_err(|error| {
        IdentityError::InvalidConfig(format!(
            "não foi possível ler a raiz de tenants {}: {error}",
            root.display()
        ))
    })?;
    for entry in entries {
        let entry = entry.map_err(|error| {
            IdentityError::InvalidConfig(format!(
                "não foi possível ler a raiz de tenants {}: {error}",
                root.display()
            ))
        })?;
        let path = entry.path();
        if path.is_dir() {
            if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
                domains.push(name.to_string());
            }
        }
    }
    domains.sort();
    Ok(domains)
}

/// Resolve a pasta do tenant que um comando vai operar, com a
/// semântica de seleção da SPEC-020: o nome dado (que precisa
/// existir), ou o único da raiz. Sem nome e vários, recusa
/// listando os domínios — operar “no primeiro” em silêncio
/// seria operar na pessoa errada. Tenant escolhido sem
/// `tenant.toml` é erro nomeado de tenant incompleto.
pub fn resolve_tenant_dir(root: &Path, selected: Option<&str>) -> Result<PathBuf> {
    if !root.is_dir() {
        return Err(IdentityError::InvalidConfig(format!(
            "raiz de tenants não existe ou não é diretório: {}",
            root.display()
        )));
    }
    let domains = tenant_domains(root)?;
    let domain = match selected {
        Some(name) => {
            if !domains.iter().any(|domain| domain == name) {
                return Err(IdentityError::InvalidConfig(format!(
                    "tenant '{name}' não existe na raiz {} (tenants: {})",
                    root.display(),
                    if domains.is_empty() {
                        "nenhum".to_string()
                    } else {
                        domains.join(", ")
                    }
                )));
            }
            name.to_string()
        }
        None => match domains.as_slice() {
            [only] => only.clone(),
            [] => {
                return Err(IdentityError::InvalidConfig(format!(
                    "raiz de tenants vazia: {}: nenhum tenant encontrado",
                    root.display()
                )))
            }
            _ => {
                return Err(IdentityError::InvalidConfig(format!(
                    "mais de um tenant na raiz e nenhum escolhido para operar \
                     (defina TRAMA_TENANT ou --tenant): {}",
                    domains.join(", ")
                )))
            }
        },
    };
    let dir = root.join(&domain);
    if !dir.join("tenant.toml").is_file() {
        return Err(IdentityError::InvalidConfig(format!(
            "tenant '{domain}' incompleto em {}: falta tenant.toml",
            dir.display()
        )));
    }
    Ok(dir)
}

/// O `handle` declarado no `tenant.toml` de uma pasta de
/// tenant, para o `setup` mirando um tenant derivar o que o
/// layout já sabe (SPEC-023). Leitura mínima e estrita do
/// campo: linha `handle = "..."` (ou aspas simples) no topo do
/// arquivo, que é o formato que a SPEC-020 define e a criação
/// escreve. Qualquer desvio devolve `None` — quem chama decide
/// o erro, nunca um handle inventado.
pub fn tenant_handle(dir: &Path) -> Option<String> {
    let text = fs::read_to_string(dir.join("tenant.toml")).ok()?;
    for line in text.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("handle") else {
            continue;
        };
        let rest = rest.trim_start();
        let Some(value) = rest.strip_prefix('=') else {
            continue;
        };
        let value = value.trim();
        for quote in ['"', '\''] {
            if let Some(inner) = value.strip_prefix(quote) {
                if let Some(end) = inner.find(quote) {
                    let handle = &inner[..end];
                    if !handle.is_empty() {
                        return Some(handle.to_string());
                    }
                }
            }
        }
        return None;
    }
    None
}
