//! Layout de tenants (ticket #51, SPEC-020, ADR-007): um domínio
//! é uma pasta, e a pasta é a unidade portável da pessoa.
//!
//! ```text
//! <raiz>/
//!   <domínio>/
//!     tenant.toml   (configuração do domínio)
//!     trama.db      (SQLite só deste domínio)
//!     media/        (mídia só deste domínio)
//!     secrets/      (chaves e segredos deste domínio)
//! ```
//!
//! Este módulo é o chão do multiusuário por domínio: descobre os
//! tenants na partida com fail-fast nomeado (nenhum tenant é
//! ignorado em silêncio), expõe o `Tenant` como endereço dos
//! componentes (banco, mídia, segredos) daquele domínio e escolhe
//! o tenant servido enquanto a resolução por Host (#52) não
//! chega. Nenhuma rota muda aqui: quem consome o tenant servido é
//! o `main`, pelos mesmos componentes de sempre.

use std::fmt;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use trama_media::MediaStore;
use trama_storage_sqlite::SqliteStore;

/// Configuração de um domínio, lida do `tenant.toml` da pasta do
/// tenant. O domínio em si **não** mora aqui: ele é o nome da
/// pasta (fonte única). O campo `domain`, quando declarado, é uma
/// trava — tem de ser igual ao nome da pasta, para uma cópia de
/// pasta esquecida não servir um domínio com os segredos de
/// outro.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TenantConfig {
    /// Identidade curta do domínio (a mesma do perfil do banco).
    pub handle: String,
    /// Nome de exibição do domínio; sem ele, vale o do perfil.
    pub display_name: Option<String>,
    /// Trava opcional: se presente, igual ao nome da pasta.
    pub domain: Option<String>,
}

/// Um tenant descoberto: um domínio, sua pasta e sua
/// configuração. É o endereço dos componentes do domínio —
/// storage, mídia e segredos abrem a partir daqui, por tenant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tenant {
    domain: String,
    root: PathBuf,
    config: TenantConfig,
}

impl Tenant {
    /// O domínio do tenant (o nome da pasta).
    pub fn domain(&self) -> &str {
        &self.domain
    }

    /// A pasta do tenant — a unidade portável inteira.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// A configuração lida do `tenant.toml`.
    pub fn config(&self) -> &TenantConfig {
        &self.config
    }

    /// O banco do tenant: `<pasta>/trama.db`.
    pub fn db_path(&self) -> PathBuf {
        self.root.join("trama.db")
    }

    /// O diretório de mídia do tenant: `<pasta>/media`.
    pub fn media_dir(&self) -> PathBuf {
        self.root.join("media")
    }

    /// O diretório de segredos do tenant: `<pasta>/secrets`.
    pub fn secrets_dir(&self) -> PathBuf {
        self.root.join("secrets")
    }

    /// Abre o storage do tenant, no banco dele.
    pub fn open_store(&self) -> Result<SqliteStore, TenantError> {
        SqliteStore::open(self.db_path()).map_err(|error| TenantError::OpenStore {
            path: self.db_path(),
            reason: error.to_string(),
        })
    }

    /// Monta o pipeline de mídia do tenant, no diretório dele.
    pub fn media_store(&self) -> MediaStore {
        MediaStore::new(self.media_dir())
    }
}

/// Erro de layout de tenants. Toda variante carrega o caminho
/// envolvido e o motivo: configuração quebrada é queda ruidosa
/// na partida (fail-fast), nunca fallback silencioso.
#[derive(Debug)]
pub enum TenantError {
    /// A raiz de tenants não existe ou não é um diretório.
    Root {
        root: PathBuf,
        reason: String,
    },
    /// A raiz existe, mas não há nenhum tenant nela.
    Empty { root: PathBuf },
    /// Uma pasta da raiz não é um tenant completo e válido.
    Invalid { path: PathBuf, reason: String },
    /// Mais de um tenant e nenhum escolhido para ser servido.
    Ambiguous { domains: Vec<String> },
    /// O tenant escolhido para ser servido não existe na raiz.
    UnknownSelection {
        domain: String,
        available: Vec<String>,
    },
    /// O banco de um tenant válido não abriu.
    OpenStore { path: PathBuf, reason: String },
}

impl fmt::Display for TenantError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TenantError::Root { root, reason } => {
                write!(f, "raiz de tenants inválida: {}: {reason}", root.display())
            }
            TenantError::Empty { root } => write!(
                f,
                "raiz de tenants vazia: {}: nenhum tenant encontrado",
                root.display()
            ),
            TenantError::Invalid { path, reason } => {
                write!(f, "tenant inválido em {}: {reason}", path.display())
            }
            TenantError::Ambiguous { domains } => write!(
                f,
                "mais de um tenant na raiz e nenhum escolhido para servir \
                 (defina TRAMA_TENANT ou --tenant): {}",
                domains.join(", ")
            ),
            TenantError::UnknownSelection { domain, available } => write!(
                f,
                "tenant '{domain}' não existe na raiz (tenants: {})",
                available.join(", ")
            ),
            TenantError::OpenStore { path, reason } => {
                write!(f, "banco do tenant não abriu: {}: {reason}", path.display())
            }
        }
    }
}

impl std::error::Error for TenantError {}

/// O nome da pasta é um domínio válido? Rótulos de
/// letras/dígitos/hífen separados por ponto, ao menos um ponto,
/// nenhum rótulo vazio nem começando/terminando em hífen.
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

/// Carrega e valida um tenant a partir da pasta dele. Qualquer
/// peça faltando ou divergente é `TenantError::Invalid` nomeando
/// a pasta e o problema.
fn load_tenant(dir: &Path) -> Result<Tenant, TenantError> {
    let invalid = |reason: String| TenantError::Invalid {
        path: dir.to_path_buf(),
        reason,
    };
    let domain = dir
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_string();
    if !valid_domain(&domain) {
        return Err(invalid(format!(
            "nome de pasta não é um domínio válido: '{domain}'"
        )));
    }
    let toml_path = dir.join("tenant.toml");
    let text = std::fs::read_to_string(&toml_path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            invalid("falta tenant.toml".to_string())
        } else {
            invalid(format!("tenant.toml ilegível: {error}"))
        }
    })?;
    let config: TenantConfig =
        toml::from_str(&text).map_err(|error| invalid(format!("tenant.toml inválido: {error}")))?;
    if config.handle.trim().is_empty() {
        return Err(invalid(
            "handle ausente ou vazio no tenant.toml".to_string(),
        ));
    }
    if let Some(declared) = &config.domain {
        if declared != &domain {
            return Err(invalid(format!(
                "domain do tenant.toml ('{declared}') difere do nome da pasta ('{domain}')"
            )));
        }
    }
    if !dir.join("trama.db").is_file() {
        return Err(invalid("falta trama.db".to_string()));
    }
    if !dir.join("media").is_dir() {
        return Err(invalid("falta o diretório media/".to_string()));
    }
    if !dir.join("secrets").is_dir() {
        return Err(invalid("falta o diretório secrets/".to_string()));
    }
    Ok(Tenant {
        domain,
        root: dir.to_path_buf(),
        config,
    })
}

/// Varre a raiz de tenants e carrega todos os válidos,
/// ordenados pelo domínio. Arquivos soltos na raiz são
/// ignorados; toda **pasta** é um candidato e precisa ser um
/// tenant completo — pasta inválida ou incompleta derruba a
/// descoberta com erro nomeado, nunca é pulada em silêncio.
pub fn discover_tenants(root: &Path) -> Result<Vec<Tenant>, TenantError> {
    if !root.exists() {
        return Err(TenantError::Root {
            root: root.to_path_buf(),
            reason: "a raiz não existe".to_string(),
        });
    }
    if !root.is_dir() {
        return Err(TenantError::Root {
            root: root.to_path_buf(),
            reason: "a raiz não é um diretório".to_string(),
        });
    }
    let mut dirs: Vec<PathBuf> = Vec::new();
    let entries = std::fs::read_dir(root).map_err(|error| TenantError::Root {
        root: root.to_path_buf(),
        reason: format!("não foi possível ler a raiz: {error}"),
    })?;
    for entry in entries {
        let entry = entry.map_err(|error| TenantError::Root {
            root: root.to_path_buf(),
            reason: format!("não foi possível ler a raiz: {error}"),
        })?;
        let path = entry.path();
        if path.is_dir() {
            dirs.push(path);
        }
    }
    dirs.sort();
    let mut tenants = Vec::with_capacity(dirs.len());
    for dir in &dirs {
        tenants.push(load_tenant(dir)?);
    }
    if tenants.is_empty() {
        return Err(TenantError::Empty {
            root: root.to_path_buf(),
        });
    }
    tenants.sort_by(|a, b| a.domain.cmp(&b.domain));
    Ok(tenants)
}

/// Escolhe o tenant servido pelo processo enquanto a resolução
/// por Host (#52) não existe: o escolhido por nome, ou o único
/// da raiz. Com vários e nenhum escolhido, recusa nomeando os
/// domínios — servir “o primeiro” em silêncio seria escolher
/// pela operadora.
pub fn select_tenant<'a>(
    tenants: &'a [Tenant],
    selected: Option<&str>,
) -> Result<&'a Tenant, TenantError> {
    if let Some(name) = selected {
        return tenants
            .iter()
            .find(|tenant| tenant.domain == name)
            .ok_or_else(|| TenantError::UnknownSelection {
                domain: name.to_string(),
                available: tenants.iter().map(|tenant| tenant.domain.clone()).collect(),
            });
    }
    match tenants {
        [only] => Ok(only),
        _ => Err(TenantError::Ambiguous {
            domains: tenants.iter().map(|tenant| tenant.domain.clone()).collect(),
        }),
    }
}
