//! Persistência SQLite local do Trama (ticket #4).
//!
//! ## Driver: rusqlite, não sqlx
//!
//! O banco é um arquivo local, single-tenant, com um processo dono. rusqlite
//! síncrono com SQLite embutido (`bundled`) resolve sem arrastar runtime
//! assíncrono, pool nem macros de compile-time para dentro do storage; sqlx
//! pagaria esse custo para ganhar concorrência que um arquivo WAL com um
//! escritor não tem. Se um dia houver um segundo processo escrevendo, a
//! conversa muda — e a trait do core continua a mesma.
//!
//! ## Async honesto
//!
//! As traits do core são `async`. Esta implementação executa a consulta
//! síncrona dentro do futuro: o lock da conexão é segurado só durante a
//! operação, nunca através de um `await`, e cada operação é uma consulta
//! local curta. Isso bloqueia a thread do executor por esse instante —
//! aceitável para o tamanho da primeira fatia, e declarado aqui em vez de
//! disfarçado. Quem quiser isolar de verdade (o servidor, ticket futuro)
//! usa os métodos síncronos inerentes (`save_entry`, `claim_due`, ...) dentro
//! de `spawn_blocking`, com um clone barato do [`SqliteStore`] (é um `Arc`).
//!
//! ## Tempos
//!
//! Timestamps são texto RFC 3339 em UTC (`...Z`), como no modelo do core.
//! Comparações de vencimento da fila são lexicográficas e só são corretas
//! nesse formato; quem chama passa `now` explicitamente, o que também torna
//! o claim determinístico em teste.

mod schema;

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use trama_core::ports::{EntryRepository, ReactionRepository};
use trama_core::{
    CoreError, Protocol, ReactionActor, ReactionType, SyndicationRecord, SyndicationStatus,
    UniversalEntry, UniversalReaction,
};

pub(crate) type Result<T> = std::result::Result<T, CoreError>;

pub(crate) fn map_err(err: rusqlite::Error) -> CoreError {
    if let rusqlite::Error::SqliteFailure(failure, Some(message)) = &err {
        if failure.code == rusqlite::ErrorCode::ConstraintViolation {
            return CoreError::Conflict(message.clone());
        }
    }
    CoreError::Storage(err.to_string())
}

fn json_err(err: serde_json::Error) -> CoreError {
    CoreError::Storage(format!("json: {err}"))
}

/// Agora em RFC 3339 UTC, sem depender de crate de tempo. Público porque
/// quem agenda retry/lease (servidor) precisa do mesmo formato comparável.
pub fn now_rfc3339() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    rfc3339_from_unix(secs)
}

/// Inverso de [`rfc3339_from_unix`]: RFC 3339 UTC (`...Z`) para segundos
/// Unix. `None` para formato fora do que o próprio Trama grava — quem
/// compara TTL não deve aceitar data criativa de terceiro sem reclamar.
pub fn unix_from_rfc3339(text: &str) -> Option<i64> {
    let text = text.strip_suffix('Z')?;
    let (date, time) = text.split_once('T')?;
    let mut date_parts = date.split('-');
    let year: i64 = date_parts.next()?.parse().ok()?;
    let month: i64 = date_parts.next()?.parse().ok()?;
    let day: i64 = date_parts.next()?.parse().ok()?;
    if date_parts.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let mut time_parts = time.split(':');
    let hour: i64 = time_parts.next()?.parse().ok()?;
    let minute: i64 = time_parts.next()?.parse().ok()?;
    let second: i64 = time_parts.next()?.parse().ok()?;
    if time_parts.next().is_some()
        || !(0..24).contains(&hour)
        || !(0..60).contains(&minute)
        || !(0..=60).contains(&second)
    {
        return None;
    }
    // days_from_civil de Howard Hinnant, domínio público.
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + hour * 3600 + minute * 60 + second)
}

/// Converte segundos Unix para RFC 3339 UTC (algoritmo civil de Howard
/// Hinnant, domínio público).
pub fn rfc3339_from_unix(secs: i64) -> String {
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

/// Item da fila de federação (outbox durável, ADR-002 revisado).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QueueItem {
    pub id: String,
    /// Entrada que originou a entrega. `None` em entrega sem entrada por
    /// trás — o `Accept` de um Follow no ActivityPub (migração 4, #9).
    pub entry_id: Option<String>,
    pub protocol: Protocol,
    /// Destino concreto da entrega: inbox/sharedInbox no ActivityPub, vazio
    /// quando o protocolo tem um destino só (relay, PDS, feed).
    pub destination: String,
    /// Payload já montado pelo adapter (atividade, evento, registro).
    pub payload_json: String,
    pub status: QueueStatus,
    pub attempts: u32,
    pub next_retry_at: String,
    pub lease_until: Option<String>,
    pub lease_owner: Option<String>,
    pub last_error: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// Estado de um item da fila.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QueueStatus {
    Pending,
    Sending,
    Done,
    Failed,
    Dead,
}

impl QueueStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            QueueStatus::Pending => "pending",
            QueueStatus::Sending => "sending",
            QueueStatus::Done => "done",
            QueueStatus::Failed => "failed",
            QueueStatus::Dead => "dead",
        }
    }

    fn from_str(value: &str) -> Result<Self> {
        Ok(match value {
            "pending" => QueueStatus::Pending,
            "sending" => QueueStatus::Sending,
            "done" => QueueStatus::Done,
            "failed" => QueueStatus::Failed,
            "dead" => QueueStatus::Dead,
            other => {
                return Err(CoreError::Storage(format!(
                    "status de fila desconhecido: {other}"
                )))
            }
        })
    }
}

/// Ator remoto ActivityPub cacheado (ticket #9): o mínimo para verificar
/// assinatura, exibir quem reagiu e entregar — nada de grafo remoto inteiro.
/// A chave pública mora aqui porque é pública; segredo nenhum passa perto.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemoteActor {
    pub actor_uri: String,
    pub inbox_url: String,
    pub shared_inbox_url: Option<String>,
    pub public_key_pem: String,
    pub public_key_id: Option<String>,
    /// Nome de exibição do documento do actor.
    pub name: Option<String>,
    /// `@usuario@dominio`, derivado de `preferredUsername` + host do id.
    pub handle: Option<String>,
    pub profile_url: Option<String>,
    pub avatar_url: Option<String>,
    /// Última busca de verdade do documento (TTL de 24h, ADR-004).
    pub fetched_at: String,
    pub updated_at: String,
}

/// Seguidora ActivityPub conhecida.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApFollower {
    pub actor_uri: String,
    pub inbox_url: String,
    pub shared_inbox_url: Option<String>,
    /// `pending`, `accepted` ou `blocked`.
    pub state: String,
    pub followed_at: String,
    pub updated_at: String,
}

/// Origem de um token criado direto pela operadora (CLI): o valor
/// que a migração 9 dá às linhas que já existiam.
pub const TOKEN_ORIGIN_API: &str = "api";

/// Origem de um token emitido pelo token endpoint IndieAuth, com
/// consentimento da operadora (ticket #30, SPEC-014).
pub const TOKEN_ORIGIN_INDIEAUTH: &str = "indieauth";

/// Token de API: só o hash mora no banco (ADR-005), nunca o token.
/// Desde o #30 o mesmo cofre guarda os access tokens IndieAuth:
/// `origin` diz quem emitiu e `client_id` guarda a URL do cliente
/// (só na origem `indieauth`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiToken {
    pub id: String,
    pub name: String,
    pub token_hash: String,
    pub scopes: Vec<String>,
    pub created_at: String,
    pub last_used_at: Option<String>,
    pub revoked_at: Option<String>,
    pub origin: String,
    pub client_id: Option<String>,
}

/// Código de autorização IndieAuth (ticket #29, SPEC-013): só o
/// SHA-256 do código mora no banco, como nos tokens. `used_at` é o
/// carimbo do primeiro resgate — tentativa de resgate queima o
/// código, então reuso é impossível por construção.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuthCode {
    pub code_hash: String,
    /// URL do cliente, na forma normalizada que o servidor gravou.
    pub client_id: String,
    /// Redirect validado na emissão, na forma normalizada.
    pub redirect_uri: String,
    /// Escopos concedidos no consentimento (nunca além do pedido).
    pub scopes: Vec<String>,
    /// Desafio PKCE S256 que o resgate precisa provar.
    pub code_challenge: String,
    pub created_at: String,
    pub expires_at: String,
    pub used_at: Option<String>,
}

/// Entrada da blocklist de moderação (ADR-006: desde a saída).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlocklistEntry {
    pub id: i64,
    /// `domain` ou `actor`.
    pub kind: String,
    /// Domínio ou identificador nativo do ator, normalizado em minúsculas
    /// para domínio; ator guarda a forma canônica de quem bloqueou.
    pub value: String,
    pub reason: Option<String>,
    pub created_at: String,
}

/// Uma ação de moderação da operadora no diário (`moderation_log`,
/// migração 7, SPEC-011). Separado do diário de ingestão do pipeline:
/// aquele registra decisões automáticas sobre candidatos; este, atos
/// dela — ação, alvo, motivo opcional e quando.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModerationAction {
    pub id: i64,
    /// `block_actor`, `unblock_actor`, `block_domain`, `unblock_domain`,
    /// `silence_domain`, `unsilence_domain`, `remove_reaction`,
    /// `approve_follower` ou `reject_follower`.
    pub action: String,
    /// `actor`, `domain`, `reaction` ou `follower`.
    pub target_kind: String,
    pub target: String,
    pub reason: Option<String>,
    pub created_at: String,
}

/// Domínio silenciado (SPEC-011): as reações dele somem da caixa
/// unificada sem rejeitar ingestão, sem tombstone e sem tocar em
/// entrega. Reversível por desenho — diferente de bloquear.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SilencedDomain {
    pub domain: String,
    pub reason: Option<String>,
    pub created_at: String,
}

/// Perfil da operadora (singleton). Chave privada nunca mora aqui (ADR-005);
/// só a pública do ActivityPub, para servir no documento do actor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActorProfile {
    pub handle: String,
    pub display_name: Option<String>,
    pub summary: Option<String>,
    pub avatar_url: Option<String>,
    pub base_url: String,
    pub ap_actor_uri: Option<String>,
    pub ap_public_key_pem: Option<String>,
    /// `keyId` das HTTP Signatures (ex.: `https://lumen.pink/ap/actor#main-key`).
    pub ap_key_id: Option<String>,
    /// Algoritmo da chave AP no nome canônico do core (ex.: `rsa_sha256`).
    pub ap_key_algorithm: Option<String>,
    pub extensions: serde_json::Value,
    pub updated_at: String,
}

/// Estado de exibição do ator de backfeed (SPEC-034): nome,
/// URL de perfil e avatar como o Trama os conhece agora.
#[derive(Debug, Clone, PartialEq)]
pub struct BackfeedActorState {
    pub name: Option<String>,
    pub profile_url: Option<String>,
    pub avatar_url: Option<String>,
}

/// Reação com o estado que o banco conhece: `deleted_at`
/// preenchido é tombstone (SPEC-008) e `held` é a retenção da
/// moderação (SPEC-032: comentário de backfeed nasce retido até
/// a operadora aprovar). A caixa unificada usa para não esconder
/// da operadora o que a moderação já fez.
#[derive(Debug, Clone, PartialEq)]
pub struct ReactionRecord {
    pub reaction: UniversalReaction,
    pub deleted_at: Option<String>,
    pub held: bool,
}

impl ReactionRecord {
    /// Tombstone é reação excluída que continua registrada para não
    /// ressuscitar na próxima ingestão (ADR-004).
    pub fn is_tombstoned(&self) -> bool {
        self.deleted_at.is_some()
    }

    /// Retida na moderação: gravada, mas fora da página pública
    /// até a operadora aprovar.
    pub fn is_held(&self) -> bool {
        self.held
    }
}

/// Uma versão anterior do conteúdo de uma reação editada na
/// origem (SPEC-032, D2): quando o silo edita, o conteúdo que
/// sai guarda a versão que entra em `reaction_versions`, em
/// ordem de registro.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReactionVersion {
    pub content_html: Option<String>,
    pub recorded_at: String,
}

/// Uma decisão do pipeline de ingestão no diário de auditoria
/// (`reaction_ingest_log`, migração 5). `outcome` é `stored`, `updated`,
/// `discarded` ou `tombstoned`; `reason` explica descarte/exclusão
/// (`blocked`, `target_not_found`, `self_echo`, `tombstone`,
/// `deleted_at_origin`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IngestAuditEntry {
    pub protocol: Protocol,
    pub external_id: String,
    pub outcome: String,
    pub reason: Option<String>,
    pub created_at: String,
}

/// O armazenamento. Clone é barato (`Arc`) e pode ir para `spawn_blocking`.
#[derive(Clone)]
pub struct SqliteStore {
    conn: Arc<Mutex<Connection>>,
}

impl SqliteStore {
    /// Abre (ou cria) o banco no caminho, aplica pragmas e migrações.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let mut conn = Connection::open(path).map_err(map_err)?;
        schema::prepare(&mut conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    /// Banco em memória, para teste e uso efêmero.
    pub fn open_in_memory() -> Result<Self> {
        let mut conn = Connection::open_in_memory().map_err(map_err)?;
        schema::prepare(&mut conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    fn lock(&self) -> Result<MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|_| CoreError::Storage("lock do banco envenenado".to_string()))
    }

    /// Versão atual do schema, para diagnóstico e teste de migração.
    pub fn schema_version(&self) -> Result<i64> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
            [],
            |row| row.get(0),
        )
        .map_err(map_err)
    }

    // ---- Entradas -------------------------------------------------------

    /// Grava ou atualiza a entrada — só a entrada: o payload vai
    /// sem `syndicated` e nenhum registro nasce daqui. Registro de
    /// sindicação é ato da porta [`SqliteStore::record_syndication`]
    /// ou da porta combinada
    /// [`SqliteStore::save_entry_with_syndications`] (SPEC-026, D2).
    /// Slug ou URL canônica de outra entrada é [`CoreError::Conflict`].
    pub fn save_entry(&self, entry: &UniversalEntry) -> Result<()> {
        let mut conn = self.lock()?;
        let tx = conn.transaction().map_err(map_err)?;
        save_entry_tx(&tx, entry)?;
        tx.commit().map_err(map_err)
    }

    /// A criação atômica de entrada com cópias declaradas (#92,
    /// SPEC-033): grava a entrada e um registro por cópia numa
    /// transação só — ou tudo, ou nada. É a porta do create que
    /// declara `syndication` (Micropub): a falha de um registro no
    /// meio do loop não deixa a entrada no ar pela metade.
    pub fn save_entry_with_syndications(
        &self,
        entry: &UniversalEntry,
        records: &[SyndicationRecord],
    ) -> Result<()> {
        let mut conn = self.lock()?;
        let tx = conn.transaction().map_err(map_err)?;
        save_entry_tx(&tx, entry)?;
        for record in records {
            upsert_syndication(&tx, &entry.id, record)?;
        }
        tx.commit().map_err(map_err)
    }

    pub fn entry_by_id(&self, id: &str) -> Result<Option<UniversalEntry>> {
        let conn = self.lock()?;
        load_entry(&conn, "id = ?1", params![id])
    }

    pub fn entry_by_slug(&self, slug: &str) -> Result<Option<UniversalEntry>> {
        let conn = self.lock()?;
        load_entry(&conn, "slug = ?1", params![slug])
    }

    pub fn entry_by_canonical_url(&self, url: &str) -> Result<Option<UniversalEntry>> {
        let conn = self.lock()?;
        load_entry(&conn, "canonical_url = ?1", params![url])
    }

    /// Mais recentes primeiro, sem apagadas.
    pub fn recent_entries(&self, limit: u32) -> Result<Vec<UniversalEntry>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT id FROM entries WHERE deleted_at IS NULL
                 ORDER BY published_at DESC, id DESC LIMIT ?1",
            )
            .map_err(map_err)?;
        let ids = stmt
            .query_map(params![limit], |row| row.get::<_, String>(0))
            .map_err(map_err)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_err)?;
        drop(stmt);
        let mut entries = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(entry) = load_entry(&conn, "id = ?1", params![id])? {
                entries.push(entry);
            }
        }
        Ok(entries)
    }

    /// Página das entradas recentes com deslocamento, para a
    /// lista de gestão do Micropub (`q=source` sem URL, #87):
    /// a mesma leitura do `recent_entries` com `OFFSET` no SQL.
    pub fn recent_entries_page(&self, limit: u32, offset: u32) -> Result<Vec<UniversalEntry>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT id FROM entries WHERE deleted_at IS NULL
                 ORDER BY published_at DESC, id DESC LIMIT ?1 OFFSET ?2",
            )
            .map_err(map_err)?;
        let ids = stmt
            .query_map(params![limit, offset], |row| row.get::<_, String>(0))
            .map_err(map_err)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_err)?;
        drop(stmt);
        let mut entries = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(entry) = load_entry(&conn, "id = ?1", params![id])? {
                entries.push(entry);
            }
        }
        Ok(entries)
    }

    /// Página de entradas das visibilidades dadas, mais recentes primeiro,
    /// sem apagadas. É a consulta da outbox ActivityPub (public+unlisted)
    /// sem varrer a tabela inteira para filtrar em memória — paginação e
    /// total precisam enxergar o mesmo conjunto.
    pub fn entries_by_visibility(
        &self,
        visibilities: &[&str],
        excluded_types: &[&str],
        limit: u32,
        offset: u32,
    ) -> Result<Vec<UniversalEntry>> {
        if visibilities.is_empty() {
            return Ok(Vec::new());
        }
        let placeholders = vec!["?"; visibilities.len()].join(",");
        let excluded = if excluded_types.is_empty() {
            String::new()
        } else {
            format!(
                " AND entry_type NOT IN ({})",
                vec!["?"; excluded_types.len()].join(",")
            )
        };
        let conn = self.lock()?;
        let sql = format!(
            "SELECT id FROM entries
             WHERE deleted_at IS NULL AND visibility IN ({placeholders}){excluded}
             ORDER BY published_at DESC, id DESC LIMIT ? OFFSET ?"
        );
        let mut stmt = conn.prepare(&sql).map_err(map_err)?;
        let mut params: Vec<rusqlite::types::Value> = visibilities
            .iter()
            .chain(excluded_types.iter())
            .map(|v| rusqlite::types::Value::Text((*v).to_string()))
            .collect();
        params.push(rusqlite::types::Value::Integer(i64::from(limit)));
        params.push(rusqlite::types::Value::Integer(i64::from(offset)));
        let ids = stmt
            .query_map(rusqlite::params_from_iter(params), |row| {
                row.get::<_, String>(0)
            })
            .map_err(map_err)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_err)?;
        drop(stmt);
        let mut entries = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(entry) = load_entry(&conn, "id = ?1", params![id])? {
                entries.push(entry);
            }
        }
        Ok(entries)
    }

    /// Contagem de entradas não apagadas nas visibilidades dadas.
    pub fn count_entries_by_visibility(
        &self,
        visibilities: &[&str],
        excluded_types: &[&str],
    ) -> Result<u64> {
        if visibilities.is_empty() {
            return Ok(0);
        }
        let placeholders = vec!["?"; visibilities.len()].join(",");
        let excluded = if excluded_types.is_empty() {
            String::new()
        } else {
            format!(
                " AND entry_type NOT IN ({})",
                vec!["?"; excluded_types.len()].join(",")
            )
        };
        let conn = self.lock()?;
        let sql = format!(
            "SELECT COUNT(*) FROM entries
             WHERE deleted_at IS NULL AND visibility IN ({placeholders}){excluded}"
        );
        let count: i64 = conn
            .query_row(
                &sql,
                rusqlite::params_from_iter(visibilities.iter().chain(excluded_types.iter())),
                |row| row.get(0),
            )
            .map_err(map_err)?;
        Ok(count.max(0) as u64)
    }

    /// Soft delete: a entrada some das leituras, o registro fica
    /// para reações não órfãs e para auditoria. As cópias que a
    /// entrada declarava (`indie_web`, SPEC-028) são removidas na
    /// mesma transação: apagar libera os endereços declarados
    /// para um repost declará-los de novo — a UNIQUE
    /// `(protocol, external_id)` é global e a linha órfã a
    /// bloquearia para sempre (#92, SPEC-033). Registros de
    /// pipeline (outros protocolos) são contabilidade de entrega
    /// e ficam. Undelete não restaura as cópias: elas se
    /// redeclaram via update, como qualquer declaração nova.
    pub fn delete_entry(&self, id: &str, deleted_at: &str) -> Result<bool> {
        let mut conn = self.lock()?;
        let tx = conn.transaction().map_err(map_err)?;
        let changed = tx
            .execute(
                "UPDATE entries SET deleted_at = ?2 WHERE id = ?1 AND deleted_at IS NULL",
                params![id, deleted_at],
            )
            .map_err(map_err)?;
        if changed > 0 {
            tx.execute(
                "DELETE FROM syndications WHERE entry_id = ?1 AND protocol = ?2",
                params![id, Protocol::IndieWeb.as_str()],
            )
            .map_err(map_err)?;
        }
        tx.commit().map_err(map_err)?;
        Ok(changed > 0)
    }

    /// Desfaz o soft delete: limpa o `deleted_at` de um tombstone.
    /// É ato explícito como o [`SqliteStore::delete_entry`] — o
    /// `save_entry` não ressuscita (o upsert dele não toca em
    /// `deleted_at`), então restaurar precisava de primitiva
    /// própria (SPEC-018). Retorna `false` se a entrada não estava
    /// excluída.
    pub fn restore_entry(&self, id: &str) -> Result<bool> {
        let conn = self.lock()?;
        let changed = conn
            .execute(
                "UPDATE entries SET deleted_at = NULL WHERE id = ?1 AND deleted_at IS NOT NULL",
                params![id],
            )
            .map_err(map_err)?;
        Ok(changed > 0)
    }

    /// Leitura de gestão pela URL canônica, enxergando tombstones:
    /// devolve a entrada e o `deleted_at` dela (`None` na tupla se
    /// viva; `None` fora dela se não há entrada com essa URL). É a
    /// leitura de quem administra (undelete, `q=source` — SPEC-018);
    /// as leituras públicas seguem filtrando apagadas.
    pub fn entry_by_canonical_url_including_deleted(
        &self,
        url: &str,
    ) -> Result<Option<(UniversalEntry, Option<String>)>> {
        let conn = self.lock()?;
        load_entry_including_deleted(&conn, "canonical_url = ?1", params![url])
    }

    pub fn record_syndication(&self, entry_id: &str, record: &SyndicationRecord) -> Result<()> {
        let conn = self.lock()?;
        upsert_syndication(&conn, entry_id, record)
    }

    /// Remove o registro de uma cópia (`entry_id`, `protocol`,
    /// `external_id`): a metade destrutiva da sincronização das
    /// cópias declaradas no update Micropub (#76, SPEC-028).
    /// Devolve se havia registro para remover.
    pub fn remove_syndication(
        &self,
        entry_id: &str,
        protocol: Protocol,
        external_id: &str,
    ) -> Result<bool> {
        let conn = self.lock()?;
        let changed = conn
            .execute(
                "DELETE FROM syndications
                 WHERE entry_id = ?1 AND protocol = ?2 AND external_id = ?3",
                params![entry_id, protocol.as_str(), external_id],
            )
            .map_err(map_err)?;
        Ok(changed > 0)
    }

    /// Os registros de sindicação de uma entrada, na ordem da tabela —
    /// a leitura de quem precisa da contabilidade (a renderização rotula
    /// os links pelo protocolo do registro, SPEC-026).
    pub fn syndications_of(&self, entry_id: &str) -> Result<Vec<SyndicationRecord>> {
        let conn = self.lock()?;
        load_syndications(&conn, entry_id)
    }

    /// Resolução de alvo do backfeed (SPEC-032): a URL é a
    /// canônica da entrada ou a URL de uma cópia declarada dela
    /// (sindicação de qualquer protocolo — quem empurra conhece
    /// a cópia no silo, não o protocolo em que ela foi
    /// declarada). Entrada apagada não é alvo.
    pub fn entry_id_by_syndication_url(&self, url: &str) -> Result<Option<String>> {
        let conn = self.lock()?;
        if let Some(entry) = load_entry(&conn, "canonical_url = ?1", params![url])? {
            return Ok(Some(entry.id));
        }
        conn.query_row(
            "SELECT s.entry_id FROM syndications s
             JOIN entries e ON e.id = s.entry_id
             WHERE s.external_id = ?1 AND e.deleted_at IS NULL",
            params![url],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_err)
    }

    pub fn resolve_syndication(
        &self,
        protocol: Protocol,
        external_id: &str,
    ) -> Result<Option<String>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT s.entry_id FROM syndications s
             JOIN entries e ON e.id = s.entry_id
             WHERE s.protocol = ?1 AND s.external_id = ?2 AND e.deleted_at IS NULL",
            params![protocol.as_str(), external_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_err)
    }

    pub fn resolve_syndication_cid(
        &self,
        protocol: Protocol,
        external_cid: &str,
    ) -> Result<Option<String>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT s.entry_id FROM syndications s
             JOIN entries e ON e.id = s.entry_id
             WHERE s.protocol = ?1 AND s.external_cid = ?2 AND e.deleted_at IS NULL",
            params![protocol.as_str(), external_cid],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_err)
    }

    // ---- Reações --------------------------------------------------------

    /// Upsert idempotente por `(protocol, external_id)`, preservando o `id`
    /// e o `parent_reaction_id` já gravados. Reação com tombstone não
    /// ressuscita: upsert sobre ela é no-op silencioso (ADR-004).
    pub fn upsert_reaction(&self, reaction: &UniversalReaction) -> Result<()> {
        self.upsert_reaction_with_raw(reaction, None)
    }

    /// Como [`SqliteStore::upsert_reaction`], guardando também o payload
    /// original para depuração. `None` preserva o payload já gravado.
    pub fn upsert_reaction_with_raw(
        &self,
        reaction: &UniversalReaction,
        raw_payload: Option<&str>,
    ) -> Result<()> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO reactions (
                 id, entry_id, protocol, external_id, reaction_type,
                 actor_native_id, actor_name, actor_handle, actor_profile_url,
                 actor_avatar_url, content_html, parent_reaction_id,
                 created_at, ingested_at, raw_payload
             ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)
             ON CONFLICT (protocol, external_id) DO UPDATE SET
                 entry_id = excluded.entry_id,
                 reaction_type = excluded.reaction_type,
                 actor_native_id = excluded.actor_native_id,
                 actor_name = excluded.actor_name,
                 actor_handle = excluded.actor_handle,
                 actor_profile_url = excluded.actor_profile_url,
                 actor_avatar_url = excluded.actor_avatar_url,
                 content_html = excluded.content_html,
                 parent_reaction_id = COALESCE(reactions.parent_reaction_id,
                                               excluded.parent_reaction_id),
                 created_at = excluded.created_at,
                 ingested_at = excluded.ingested_at,
                 raw_payload = COALESCE(excluded.raw_payload, reactions.raw_payload)
             WHERE reactions.deleted_at IS NULL",
            params![
                reaction.id,
                reaction.entry_id,
                reaction.protocol.as_str(),
                reaction.external_id,
                reaction.reaction_type.as_str(),
                reaction.actor.native_id,
                reaction.actor.name,
                reaction.actor.handle,
                reaction.actor.profile_url,
                reaction.actor.avatar_url,
                reaction.content_html,
                reaction.parent_reaction_id,
                reaction.created_at,
                reaction.ingested_at,
                raw_payload,
            ],
        )
        .map_err(map_err)?;
        Ok(())
    }

    /// Apaga deixando tombstone. Retorna `false` se não havia reação viva
    /// com esse identificador (desconhecida ou já apagada).
    pub fn delete_reaction_at(
        &self,
        protocol: Protocol,
        external_id: &str,
        deleted_at: &str,
    ) -> Result<bool> {
        let conn = self.lock()?;
        let changed = conn
            .execute(
                "UPDATE reactions SET deleted_at = ?3
                 WHERE protocol = ?1 AND external_id = ?2 AND deleted_at IS NULL",
                params![protocol.as_str(), external_id, deleted_at],
            )
            .map_err(map_err)?;
        Ok(changed > 0)
    }

    pub fn reaction_by_external(
        &self,
        protocol: Protocol,
        external_id: &str,
    ) -> Result<Option<UniversalReaction>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {REACTION_COLUMNS} FROM reactions
                 WHERE protocol = ?1 AND external_id = ?2 AND deleted_at IS NULL"
            ))
            .map_err(map_err)?;
        let reaction = stmt
            .query_row(params![protocol.as_str(), external_id], row_to_reaction)
            .optional()
            .map_err(map_err)?;
        Ok(reaction)
    }

    /// Reações vivas da entrada, mais antigas primeiro (ordem de conversa).
    pub fn reactions_for_entry(&self, entry_id: &str) -> Result<Vec<UniversalReaction>> {
        Ok(self
            .reaction_records_for_entry(entry_id, None, false)?
            .into_iter()
            .map(|record| record.reaction)
            .collect())
    }

    /// Reações da entrada com o estado de exclusão visível: registro com
    /// `deleted_at` preenchido é tombstone (o estado de moderação que o
    /// banco já conhece — moderação completa é o #13). A caixa unificada
    /// (#10) consome daqui; `include_deleted = false` devolve só vivas.
    /// Filtro por protocolo é opcional. Ordem de conversa
    /// (`created_at, id`), a mesma da página canônica.
    pub fn reaction_records_for_entry(
        &self,
        entry_id: &str,
        protocol: Option<Protocol>,
        include_deleted: bool,
    ) -> Result<Vec<ReactionRecord>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {REACTION_COLUMNS}, deleted_at FROM reactions
                 WHERE entry_id = ?1
                   AND (?2 IS NULL OR protocol = ?2)
                   AND (?3 OR deleted_at IS NULL)
                 ORDER BY created_at ASC, id ASC"
            ))
            .map_err(map_err)?;
        let records = stmt
            .query_map(
                params![
                    entry_id,
                    protocol.map(|protocol| protocol.as_str()),
                    include_deleted
                ],
                |row| {
                    Ok(ReactionRecord {
                        reaction: row_to_reaction(row)?,
                        // REACTION_COLUMNS tem 15 colunas (0..=14,
                        // held por último); deleted_at é a 16ª da
                        // consulta.
                        held: row.get::<_, i64>(14)? != 0,
                        deleted_at: row.get(15)?,
                    })
                },
            )
            .map_err(map_err)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_err)?;
        Ok(records)
    }

    /// Existe tombstone para `(protocol, external_id)`? O pipeline (#10)
    /// consulta antes do upsert para poder dizer "descartado por
    /// tombstone" em vez de fingir que gravou — o upsert sobre tombstone
    /// é no-op silencioso de propósito (ADR-004).
    pub fn reaction_tombstone_exists(&self, protocol: Protocol, external_id: &str) -> Result<bool> {
        let conn = self.lock()?;
        let exists: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM reactions
                               WHERE protocol = ?1 AND external_id = ?2
                                 AND deleted_at IS NOT NULL)",
                params![protocol.as_str(), external_id],
                |row| row.get(0),
            )
            .map_err(map_err)?;
        Ok(exists)
    }

    /// Reações recentes de **todas** as entradas, mais novas primeiro —
    /// a visão geral da caixa unificada no cliente (#11). A visão por
    /// entrada continua em [`SqliteStore::reaction_records_for_entry`].
    pub fn recent_reaction_records(
        &self,
        limit: u32,
        protocol: Option<Protocol>,
        include_deleted: bool,
    ) -> Result<Vec<ReactionRecord>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {REACTION_COLUMNS}, deleted_at FROM reactions
                 WHERE (?1 IS NULL OR protocol = ?1)
                   AND (?2 OR deleted_at IS NULL)
                 ORDER BY created_at DESC, id DESC LIMIT ?3"
            ))
            .map_err(map_err)?;
        let records = stmt
            .query_map(
                params![
                    protocol.map(|protocol| protocol.as_str()),
                    include_deleted,
                    limit
                ],
                |row| {
                    Ok(ReactionRecord {
                        reaction: row_to_reaction(row)?,
                        held: row.get::<_, i64>(14)? != 0,
                        deleted_at: row.get(15)?,
                    })
                },
            )
            .map_err(map_err)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_err)?;
        Ok(records)
    }

    /// Uma reação pelo id interno, viva ou tombstone — é por ele que o
    /// cliente (#11) endereça responder/apagar sem expor o par
    /// `(protocol, external_id)` em URL (o external_id é URL e tem barra).
    pub fn reaction_record_by_id(&self, id: &str) -> Result<Option<ReactionRecord>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {REACTION_COLUMNS}, deleted_at FROM reactions WHERE id = ?1"
            ))
            .map_err(map_err)?;
        let record = stmt
            .query_row(params![id], |row| {
                Ok(ReactionRecord {
                    reaction: row_to_reaction(row)?,
                    held: row.get::<_, i64>(14)? != 0,
                    deleted_at: row.get(15)?,
                })
            })
            .optional()
            .map_err(map_err)?;
        Ok(record)
    }

    // ---- Backfeed (SPEC-032, #77) ----------------------------------------
    //
    // As reações de silo moram na mesma tabela `reactions`, mas o
    // protocolo delas é texto livre (`backfeed:<silo>`), fora do
    // enum do modelo — por isso esta família de métodos endereça
    // pelo texto do protocolo, e não pelo `Protocol`.

    /// A reação de backfeed pela chave (protocolo em texto,
    /// id externo), viva ou tombstone — quem ingere precisa
    /// enxergar o tombstone pra distinguir edição, restauração
    /// e reenvio.
    pub fn backfeed_reaction(
        &self,
        protocol_text: &str,
        external_id: &str,
    ) -> Result<Option<ReactionRecord>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {REACTION_COLUMNS}, deleted_at FROM reactions
                 WHERE protocol = ?1 AND external_id = ?2"
            ))
            .map_err(map_err)?;
        let record = stmt
            .query_row(params![protocol_text, external_id], |row| {
                Ok(ReactionRecord {
                    reaction: row_to_reaction(row)?,
                    held: row.get::<_, i64>(14)? != 0,
                    deleted_at: row.get(15)?,
                })
            })
            .optional()
            .map_err(map_err)?;
        Ok(record)
    }

    /// Estado conhecido do ator `(protocol, actor_native_id)`:
    /// a linha mais recentemente ingerida dele (SPEC-034). É a
    /// base do merge do ator canônico: o que o payload não
    /// traz, o ator já conhecido fornece.
    pub fn backfeed_actor_state(
        &self,
        protocol_text: &str,
        native_id: &str,
    ) -> Result<Option<BackfeedActorState>> {
        let conn = self.lock()?;
        let state = conn
            .query_row(
                "SELECT actor_name, actor_profile_url, actor_avatar_url
                 FROM reactions
                 WHERE protocol = ?1 AND actor_native_id = ?2
                 ORDER BY ingested_at DESC, rowid DESC
                 LIMIT 1",
                params![protocol_text, native_id],
                |row| {
                    Ok(BackfeedActorState {
                        name: row.get(0)?,
                        profile_url: row.get(1)?,
                        avatar_url: row.get(2)?,
                    })
                },
            )
            .optional()
            .map_err(map_err)?;
        Ok(state)
    }

    /// Propaga o estado do ator pra todas as reações dele
    /// (SPEC-034): o ator é um objeto canônico por
    /// `(protocol, actor_native_id)`, então nome, perfil e
    /// avatar são os mesmos em todas as linhas dele — a
    /// identidade atual vale pras reações antigas também.
    pub fn propagate_backfeed_actor(
        &self,
        protocol_text: &str,
        native_id: &str,
        name: Option<&str>,
        profile_url: Option<&str>,
        avatar_url: Option<&str>,
    ) -> Result<()> {
        let conn = self.lock()?;
        conn.execute(
            "UPDATE reactions
             SET actor_name = ?3, actor_profile_url = ?4, actor_avatar_url = ?5
             WHERE protocol = ?1 AND actor_native_id = ?2",
            params![protocol_text, native_id, name, profile_url, avatar_url],
        )
        .map_err(map_err)?;
        Ok(())
    }

    /// Grava reação nova com o protocolo em texto e o estado de
    /// retenção dado. A chave `(protocol, external_id)` é a da
    /// tabela: quem chama já conferiu que não há linha com ela.
    pub fn insert_reaction_text(
        &self,
        protocol_text: &str,
        reaction: &UniversalReaction,
        raw_payload: Option<&str>,
        held: bool,
    ) -> Result<()> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO reactions (
                 id, entry_id, protocol, external_id, reaction_type,
                 actor_native_id, actor_name, actor_handle, actor_profile_url,
                 actor_avatar_url, content_html, parent_reaction_id,
                 created_at, ingested_at, raw_payload, held
             ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16)",
            params![
                reaction.id,
                reaction.entry_id,
                protocol_text,
                reaction.external_id,
                reaction.reaction_type.as_str(),
                reaction.actor.native_id,
                reaction.actor.name,
                reaction.actor.handle,
                reaction.actor.profile_url,
                reaction.actor.avatar_url,
                reaction.content_html,
                reaction.parent_reaction_id,
                reaction.created_at,
                reaction.ingested_at,
                raw_payload,
                i64::from(held),
            ],
        )
        .map_err(map_err)?;
        Ok(())
    }

    /// Atualiza o conteúdo exibido e o ator de uma reação
    /// existente (edição vinda do silo), preservando id, entrada,
    /// `created_at`, retenção e tombstone — quem orquestra é o
    /// endpoint, que guarda a versão anterior antes de chamar.
    pub fn update_reaction_text(
        &self,
        protocol_text: &str,
        reaction: &UniversalReaction,
        raw_payload: Option<&str>,
    ) -> Result<()> {
        let conn = self.lock()?;
        conn.execute(
            "UPDATE reactions SET
                 reaction_type = ?3,
                 actor_native_id = ?4, actor_name = ?5, actor_handle = ?6,
                 actor_profile_url = ?7, actor_avatar_url = ?8,
                 content_html = ?9, ingested_at = ?10,
                 raw_payload = COALESCE(?11, raw_payload)
             WHERE protocol = ?1 AND external_id = ?2",
            params![
                protocol_text,
                reaction.external_id,
                reaction.reaction_type.as_str(),
                reaction.actor.native_id,
                reaction.actor.name,
                reaction.actor.handle,
                reaction.actor.profile_url,
                reaction.actor.avatar_url,
                reaction.content_html,
                reaction.ingested_at,
                raw_payload,
            ],
        )
        .map_err(map_err)?;
        Ok(())
    }

    /// Soft delete pelo texto do protocolo (a remoção sinalizada
    /// pelo coletor). Retorna `false` se não havia reação viva
    /// com essa chave.
    pub fn delete_reaction_text(
        &self,
        protocol_text: &str,
        external_id: &str,
        deleted_at: &str,
    ) -> Result<bool> {
        let conn = self.lock()?;
        let changed = conn
            .execute(
                "UPDATE reactions SET deleted_at = ?3
                 WHERE protocol = ?1 AND external_id = ?2 AND deleted_at IS NULL",
                params![protocol_text, external_id, deleted_at],
            )
            .map_err(map_err)?;
        Ok(changed > 0)
    }

    /// Desfaz o soft delete (o silo desfez a remoção e o coletor
    /// reenviou a reação). Retorna `false` se não havia tombstone
    /// com essa chave.
    pub fn restore_reaction_text(&self, protocol_text: &str, external_id: &str) -> Result<bool> {
        let conn = self.lock()?;
        let changed = conn
            .execute(
                "UPDATE reactions SET deleted_at = NULL
                 WHERE protocol = ?1 AND external_id = ?2 AND deleted_at IS NOT NULL",
                params![protocol_text, external_id],
            )
            .map_err(map_err)?;
        Ok(changed > 0)
    }

    /// Guarda uma versão anterior do conteúdo de uma reação
    /// (edição na origem, D2).
    pub fn push_reaction_version(
        &self,
        reaction_id: &str,
        content_html: Option<&str>,
        recorded_at: &str,
    ) -> Result<()> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO reaction_versions (reaction_id, content_html, recorded_at)
             VALUES (?1, ?2, ?3)",
            params![reaction_id, content_html, recorded_at],
        )
        .map_err(map_err)?;
        Ok(())
    }

    /// As versões anteriores do conteúdo de uma reação, da mais
    /// antiga pra mais nova.
    pub fn reaction_versions_of(&self, reaction_id: &str) -> Result<Vec<ReactionVersion>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT content_html, recorded_at FROM reaction_versions
                 WHERE reaction_id = ?1 ORDER BY id",
            )
            .map_err(map_err)?;
        let versions = stmt
            .query_map(params![reaction_id], |row| {
                Ok(ReactionVersion {
                    content_html: row.get(0)?,
                    recorded_at: row.get(1)?,
                })
            })
            .map_err(map_err)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_err)?;
        Ok(versions)
    }

    /// Liga/desliga a retenção de moderação de uma reação, pelo
    /// id interno — é a primitiva do botão Aprovar da caixa.
    /// Retorna `false` se a reação não existe.
    pub fn set_reaction_held(&self, reaction_id: &str, held: bool) -> Result<bool> {
        let conn = self.lock()?;
        let changed = conn
            .execute(
                "UPDATE reactions SET held = ?2 WHERE id = ?1",
                params![reaction_id, i64::from(held)],
            )
            .map_err(map_err)?;
        Ok(changed > 0)
    }

    /// Últimas decisões do diário de ingestão, mais novas primeiro — a
    /// página de saúde do cliente (#11) mostra o rabo do diário.
    pub fn ingest_audit_recent(&self, limit: u32) -> Result<Vec<IngestAuditEntry>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT protocol, external_id, outcome, reason, created_at
                 FROM reaction_ingest_log
                 ORDER BY id DESC LIMIT ?1",
            )
            .map_err(map_err)?;
        let entries = stmt
            .query_map(params![limit], |row| {
                let protocol: String = row.get(0)?;
                Ok(IngestAuditEntry {
                    protocol: protocol_from_str(&protocol).unwrap_or(Protocol::Local),
                    external_id: row.get(1)?,
                    outcome: row.get(2)?,
                    reason: row.get(3)?,
                    created_at: row.get(4)?,
                })
            })
            .map_err(map_err)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_err)?;
        Ok(entries)
    }

    /// Registra uma decisão do pipeline de ingestão no diário de
    /// auditoria (migração 5, SPEC-008).
    pub fn record_ingest_audit(&self, entry: &IngestAuditEntry) -> Result<()> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO reaction_ingest_log (protocol, external_id, outcome, reason, created_at)
             VALUES (?1,?2,?3,?4,?5)",
            params![
                entry.protocol.as_str(),
                entry.external_id,
                entry.outcome,
                entry.reason,
                entry.created_at,
            ],
        )
        .map_err(map_err)?;
        Ok(())
    }

    /// Decisões de auditoria de uma reação, da mais antiga para a mais
    /// recente — é a trilha que a Natasha lê quando uma reação "sumiu"
    /// ou "não entrou".
    pub fn ingest_audit_for(
        &self,
        protocol: Protocol,
        external_id: &str,
    ) -> Result<Vec<IngestAuditEntry>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT protocol, external_id, outcome, reason, created_at
                 FROM reaction_ingest_log
                 WHERE protocol = ?1 AND external_id = ?2
                 ORDER BY id ASC",
            )
            .map_err(map_err)?;
        let entries = stmt
            .query_map(params![protocol.as_str(), external_id], |row| {
                let protocol: String = row.get(0)?;
                Ok(IngestAuditEntry {
                    protocol: protocol_from_str(&protocol).unwrap_or(Protocol::Local),
                    external_id: row.get(1)?,
                    outcome: row.get(2)?,
                    reason: row.get(3)?,
                    created_at: row.get(4)?,
                })
            })
            .map_err(map_err)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_err)?;
        Ok(entries)
    }

    // ---- Fila de federação ----------------------------------------------

    /// Enfileira sem duplicar: se já há item ativo para
    /// entrada+protocolo+destino, devolve o id dele e não cria outro —
    /// retry de publicação não vira publicação dobrada. Item concluído ou
    /// morto libera um novo (update/delete posterior).
    pub fn enqueue(&self, item: &QueueItem) -> Result<String> {
        let conn = self.lock()?;
        let existing: Option<String> = conn
            .query_row(
                "SELECT id FROM federation_queue
                 WHERE entry_id IS ?1 AND protocol = ?2 AND destination = ?3
                   AND status IN ('pending','sending','failed')",
                params![item.entry_id, item.protocol.as_str(), item.destination],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_err)?;
        if let Some(id) = existing {
            return Ok(id);
        }
        conn.execute(
            "INSERT INTO federation_queue (
                 id, entry_id, protocol, destination, payload_json, status,
                 attempts, next_retry_at, lease_until, lease_owner, last_error,
                 created_at, updated_at
             ) VALUES (?1,?2,?3,?4,?5,'pending',0,?6,NULL,NULL,NULL,?7,?7)",
            params![
                item.id,
                item.entry_id,
                item.protocol.as_str(),
                item.destination,
                item.payload_json,
                item.next_retry_at,
                item.created_at,
            ],
        )
        .map_err(map_err)?;
        Ok(item.id.clone())
    }

    /// Claim atômico dos itens vencidos: pendentes/falhados com
    /// `next_retry_at <= now` e itens em envio com lease vencido (worker que
    /// morreu no meio). Marca `sending`, carimba lease e dono, incrementa
    /// tentativas, e devolve o que pegou. Dois claims concorrentes não
    /// pegam o mesmo item: a atualização é uma instrução só, sob o lock.
    pub fn claim_due(
        &self,
        now: &str,
        lease_until: &str,
        owner: &str,
        limit: u32,
    ) -> Result<Vec<QueueItem>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(&format!(
                "UPDATE federation_queue
                 SET status = 'sending', lease_until = ?2, lease_owner = ?3,
                     attempts = attempts + 1, updated_at = ?1
                 WHERE id IN (
                     SELECT id FROM federation_queue
                     WHERE (status IN ('pending','failed') AND next_retry_at <= ?1)
                        OR (status = 'sending' AND lease_until IS NOT NULL
                            AND lease_until <= ?1)
                     ORDER BY next_retry_at ASC, created_at ASC
                     LIMIT ?4
                 )
                 RETURNING {QUEUE_COLUMNS}"
            ))
            .map_err(map_err)?;
        let items = stmt
            .query_map(params![now, lease_until, owner, limit], row_to_queue_item)
            .map_err(map_err)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_err)?;
        Ok(items)
    }

    /// Marca entrega concluída e solta o lease.
    pub fn complete_queue_item(&self, id: &str, now: &str) -> Result<bool> {
        let conn = self.lock()?;
        let changed = conn
            .execute(
                "UPDATE federation_queue
                 SET status = 'done', lease_until = NULL, lease_owner = NULL,
                     last_error = NULL, updated_at = ?2
                 WHERE id = ?1",
                params![id, now],
            )
            .map_err(map_err)?;
        Ok(changed > 0)
    }

    /// Registra falha com próximo retry, ou morte definitiva (`dead`) quando
    /// o destino não merece mais tentativas (instância morta, 410, ...).
    pub fn fail_queue_item(
        &self,
        id: &str,
        error: &str,
        next_retry_at: &str,
        dead: bool,
        now: &str,
    ) -> Result<bool> {
        let conn = self.lock()?;
        let changed = conn
            .execute(
                "UPDATE federation_queue
                 SET status = ?4, lease_until = NULL, lease_owner = NULL,
                     last_error = ?2, next_retry_at = ?3, updated_at = ?5
                 WHERE id = ?1",
                params![
                    id,
                    error,
                    next_retry_at,
                    if dead { "dead" } else { "failed" },
                    now
                ],
            )
            .map_err(map_err)?;
        Ok(changed > 0)
    }

    /// Devolve um item reclamado à fila **sem gastar a tentativa**: o claim
    /// incrementa `attempts`, mas quem reclamou era o worker do protocolo
    /// errado (a fila é uma só para IndieWeb e ActivityPub) ou faltou a
    /// chave de assinatura. Sem isto, worker alheio comia a tentativa dos
    /// outros até matar entregas saudáveis.
    pub fn release_queue_item(&self, id: &str, now: &str) -> Result<bool> {
        let conn = self.lock()?;
        let changed = conn
            .execute(
                "UPDATE federation_queue
                 SET status = 'pending', attempts = MAX(attempts - 1, 0),
                     lease_until = NULL, lease_owner = NULL, updated_at = ?2
                 WHERE id = ?1 AND status = 'sending'",
                params![id, now],
            )
            .map_err(map_err)?;
        Ok(changed > 0)
    }

    /// Itens recentes da fila, mais novos primeiro — a página de saúde
    /// do cliente (#11) lê daqui, sem claim nem efeito colateral.
    pub fn queue_recent(&self, limit: u32) -> Result<Vec<QueueItem>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {QUEUE_COLUMNS} FROM federation_queue
                 ORDER BY created_at DESC, id DESC LIMIT ?1"
            ))
            .map_err(map_err)?;
        let items = stmt
            .query_map(params![limit], row_to_queue_item)
            .map_err(map_err)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_err)?;
        Ok(items)
    }

    /// Contagem da fila por estado (`pending`, `sending`, `done`,
    /// `failed`, `dead`), na ordem fixa dessa lista.
    pub fn queue_counts(&self) -> Result<Vec<(QueueStatus, i64)>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare("SELECT status, COUNT(*) FROM federation_queue GROUP BY status")
            .map_err(map_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })
            .map_err(map_err)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_err)?;
        let mut counts = Vec::new();
        for status in [
            QueueStatus::Pending,
            QueueStatus::Sending,
            QueueStatus::Done,
            QueueStatus::Failed,
            QueueStatus::Dead,
        ] {
            let count = rows
                .iter()
                .find(|(name, _)| name == status.as_str())
                .map(|(_, count)| *count)
                .unwrap_or(0);
            counts.push((status, count));
        }
        Ok(counts)
    }

    /// Retry manual (cliente, #11): item `failed`/`dead` volta a
    /// `pending` vencendo agora. Tentativas e último erro ficam como
    /// histórico até o worker concluir ou falhar de novo. Item em outro
    /// estado não muda: retry não ressuscita entrega em andamento.
    pub fn retry_queue_item(&self, id: &str, now: &str) -> Result<bool> {
        let conn = self.lock()?;
        let changed = conn
            .execute(
                "UPDATE federation_queue
                 SET status = 'pending', next_retry_at = ?2,
                     lease_until = NULL, lease_owner = NULL, updated_at = ?2
                 WHERE id = ?1 AND status IN ('failed','dead')",
                params![id, now],
            )
            .map_err(map_err)?;
        Ok(changed > 0)
    }

    pub fn queue_item(&self, id: &str) -> Result<Option<QueueItem>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {QUEUE_COLUMNS} FROM federation_queue WHERE id = ?1"
            ))
            .map_err(map_err)?;
        let item = stmt
            .query_row(params![id], row_to_queue_item)
            .optional()
            .map_err(map_err)?;
        Ok(item)
    }

    // ---- Seguidoras, tokens, blocklist, perfil ---------------------------

    pub fn upsert_follower(&self, follower: &ApFollower) -> Result<()> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO ap_followers
                 (actor_uri, inbox_url, shared_inbox_url, state, followed_at, updated_at)
             VALUES (?1,?2,?3,?4,?5,?6)
             ON CONFLICT (actor_uri) DO UPDATE SET
                 inbox_url = excluded.inbox_url,
                 shared_inbox_url = excluded.shared_inbox_url,
                 state = excluded.state,
                 updated_at = excluded.updated_at",
            params![
                follower.actor_uri,
                follower.inbox_url,
                follower.shared_inbox_url,
                follower.state,
                follower.followed_at,
                follower.updated_at,
            ],
        )
        .map_err(map_err)?;
        Ok(())
    }

    pub fn followers(&self, state: Option<&str>) -> Result<Vec<ApFollower>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT actor_uri, inbox_url, shared_inbox_url, state, followed_at, updated_at
                 FROM ap_followers
                 WHERE (?1 IS NULL OR state = ?1)
                 ORDER BY followed_at ASC, actor_uri ASC",
            )
            .map_err(map_err)?;
        let rows = stmt
            .query_map(params![state], |row| {
                Ok(ApFollower {
                    actor_uri: row.get(0)?,
                    inbox_url: row.get(1)?,
                    shared_inbox_url: row.get(2)?,
                    state: row.get(3)?,
                    followed_at: row.get(4)?,
                    updated_at: row.get(5)?,
                })
            })
            .map_err(map_err)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_err)?;
        Ok(rows)
    }

    pub fn remove_follower(&self, actor_uri: &str) -> Result<bool> {
        let conn = self.lock()?;
        let changed = conn
            .execute(
                "DELETE FROM ap_followers WHERE actor_uri = ?1",
                params![actor_uri],
            )
            .map_err(map_err)?;
        Ok(changed > 0)
    }

    // ---- Atores remotos e idempotência do inbox (ticket #9) --------------

    /// Ator remoto cacheado, se já resolvido alguma vez.
    pub fn remote_actor(&self, actor_uri: &str) -> Result<Option<RemoteActor>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT actor_uri, inbox_url, shared_inbox_url, public_key_pem,
                        public_key_id, name, handle, profile_url, avatar_url,
                        fetched_at, updated_at
                 FROM ap_remote_actors WHERE actor_uri = ?1",
            )
            .map_err(map_err)?;
        let actor = stmt
            .query_row(params![actor_uri], row_to_remote_actor)
            .optional()
            .map_err(map_err)?;
        Ok(actor)
    }

    /// Grava/atualiza o cache do ator remoto. `fetched_at` só anda na
    /// busca de verdade; quem chama decide (atualizar sem buscar não
    /// renova o TTL de 24h do ADR-004).
    pub fn upsert_remote_actor(&self, actor: &RemoteActor) -> Result<()> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO ap_remote_actors
                 (actor_uri, inbox_url, shared_inbox_url, public_key_pem,
                  public_key_id, name, handle, profile_url, avatar_url,
                  fetched_at, updated_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)
             ON CONFLICT (actor_uri) DO UPDATE SET
                 inbox_url = excluded.inbox_url,
                 shared_inbox_url = excluded.shared_inbox_url,
                 public_key_pem = excluded.public_key_pem,
                 public_key_id = excluded.public_key_id,
                 name = excluded.name,
                 handle = excluded.handle,
                 profile_url = excluded.profile_url,
                 avatar_url = excluded.avatar_url,
                 fetched_at = excluded.fetched_at,
                 updated_at = excluded.updated_at",
            params![
                actor.actor_uri,
                actor.inbox_url,
                actor.shared_inbox_url,
                actor.public_key_pem,
                actor.public_key_id,
                actor.name,
                actor.handle,
                actor.profile_url,
                actor.avatar_url,
                actor.fetched_at,
                actor.updated_at,
            ],
        )
        .map_err(map_err)?;
        Ok(())
    }

    /// A atividade do inbox já foi processada? Replay com o mesmo `id`
    /// não duplica reação, seguidora nem Accept (idempotência, #9).
    pub fn activity_processed(&self, activity_id: &str) -> Result<bool> {
        let conn = self.lock()?;
        let exists: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM ap_processed_activities
                                WHERE activity_id = ?1)",
                params![activity_id],
                |row| row.get(0),
            )
            .map_err(map_err)?;
        Ok(exists)
    }

    pub fn record_processed_activity(
        &self,
        activity_id: &str,
        activity_type: &str,
        processed_at: &str,
    ) -> Result<()> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT OR IGNORE INTO ap_processed_activities
                 (activity_id, activity_type, processed_at) VALUES (?1,?2,?3)",
            params![activity_id, activity_type, processed_at],
        )
        .map_err(map_err)?;
        Ok(())
    }

    pub fn create_api_token(&self, token: &ApiToken) -> Result<()> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO api_tokens
                 (id, name, token_hash, scopes_json, created_at, last_used_at, revoked_at,
                  origin, client_id)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![
                token.id,
                token.name,
                token.token_hash,
                serde_json::to_string(&token.scopes).map_err(json_err)?,
                token.created_at,
                token.last_used_at,
                token.revoked_at,
                token.origin,
                token.client_id,
            ],
        )
        .map_err(map_err)?;
        Ok(())
    }

    /// Autentica pelo hash: token revogado não autentica. Não carimba
    /// `last_used_at` — isso é decisão de quem chama, via
    /// [`SqliteStore::touch_api_token`], para leitura não virar escrita.
    pub fn authenticate_api_token(&self, token_hash: &str) -> Result<Option<ApiToken>> {
        let conn = self.lock()?;
        let token = conn
            .query_row(
                "SELECT id, name, token_hash, scopes_json, created_at, last_used_at, revoked_at,
                        origin, client_id
                 FROM api_tokens WHERE token_hash = ?1 AND revoked_at IS NULL",
                params![token_hash],
                row_to_api_token,
            )
            .optional()
            .map_err(map_err)?;
        Ok(token)
    }

    pub fn touch_api_token(&self, id: &str, used_at: &str) -> Result<()> {
        let conn = self.lock()?;
        conn.execute(
            "UPDATE api_tokens SET last_used_at = ?2 WHERE id = ?1",
            params![id, used_at],
        )
        .map_err(map_err)?;
        Ok(())
    }

    pub fn revoke_api_token(&self, id: &str, revoked_at: &str) -> Result<bool> {
        let conn = self.lock()?;
        let changed = conn
            .execute(
                "UPDATE api_tokens SET revoked_at = ?2
                 WHERE id = ?1 AND revoked_at IS NULL",
                params![id, revoked_at],
            )
            .map_err(map_err)?;
        Ok(changed > 0)
    }

    pub fn api_tokens(&self) -> Result<Vec<ApiToken>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT id, name, token_hash, scopes_json, created_at, last_used_at, revoked_at,
                        origin, client_id
                 FROM api_tokens ORDER BY created_at ASC, id ASC",
            )
            .map_err(map_err)?;
        let tokens = stmt
            .query_map([], row_to_api_token)
            .map_err(map_err)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_err)?;
        Ok(tokens)
    }

    /// Grava um código de autorização IndieAuth (só o hash, #29).
    pub fn create_auth_code(&self, code: &AuthCode) -> Result<()> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO auth_codes
                 (code_hash, client_id, redirect_uri, scopes_json, code_challenge,
                  created_at, expires_at, used_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            params![
                code.code_hash,
                code.client_id,
                code.redirect_uri,
                serde_json::to_string(&code.scopes).map_err(json_err)?,
                code.code_challenge,
                code.created_at,
                code.expires_at,
                code.used_at,
            ],
        )
        .map_err(map_err)?;
        Ok(())
    }

    /// Código de autorização pelo hash — usado ou não, expirado ou
    /// não: quem classifica o resgate é a `trama-identity`.
    pub fn auth_code_by_hash(&self, code_hash: &str) -> Result<Option<AuthCode>> {
        let conn = self.lock()?;
        let code = conn
            .query_row(
                "SELECT code_hash, client_id, redirect_uri, scopes_json, code_challenge,
                        created_at, expires_at, used_at
                 FROM auth_codes WHERE code_hash = ?1",
                params![code_hash],
                row_to_auth_code,
            )
            .optional()
            .map_err(map_err)?;
        Ok(code)
    }

    /// Carimba o resgate do código, uma vez só: a atualização só pega
    /// em código ainda não usado, então dois resgates concorrentes
    /// nunca passam os dois. `false` = já estava usado (ou não existe).
    pub fn mark_auth_code_used(&self, code_hash: &str, used_at: &str) -> Result<bool> {
        let conn = self.lock()?;
        let changed = conn
            .execute(
                "UPDATE auth_codes SET used_at = ?2
                 WHERE code_hash = ?1 AND used_at IS NULL",
                params![code_hash, used_at],
            )
            .map_err(map_err)?;
        Ok(changed > 0)
    }

    /// Bloqueia domínio ou ator. Domínio é normalizado para minúsculas e sem
    /// ponto final. Repetir o mesmo bloqueio atualiza o motivo.
    pub fn block(&self, kind: &str, value: &str, reason: Option<&str>, now: &str) -> Result<()> {
        let value = normalize_block_value(kind, value);
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO blocklist (kind, value, reason, created_at)
             VALUES (?1,?2,?3,?4)
             ON CONFLICT (kind, value) DO UPDATE SET reason = excluded.reason",
            params![kind, value, reason, now],
        )
        .map_err(map_err)?;
        Ok(())
    }

    pub fn unblock(&self, kind: &str, value: &str) -> Result<bool> {
        let value = normalize_block_value(kind, value);
        let conn = self.lock()?;
        let changed = conn
            .execute(
                "DELETE FROM blocklist WHERE kind = ?1 AND value = ?2",
                params![kind, value],
            )
            .map_err(map_err)?;
        Ok(changed > 0)
    }

    /// Verdadeiro se o ator está bloqueado diretamente ou pelo domínio dele.
    /// `actor_id` é o identificador nativo (URI do actor, URL de perfil).
    pub fn is_blocked(&self, actor_id: &str) -> Result<bool> {
        let conn = self.lock()?;
        let by_actor: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM blocklist WHERE kind = 'actor' AND value = ?1)",
                params![actor_id],
                |row| row.get(0),
            )
            .map_err(map_err)?;
        if by_actor {
            return Ok(true);
        }
        match host_of(actor_id) {
            Some(host) => {
                let by_domain: bool = conn
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM blocklist
                                       WHERE kind = 'domain' AND value = ?1)",
                        params![host],
                        |row| row.get(0),
                    )
                    .map_err(map_err)?;
                Ok(by_domain)
            }
            None => Ok(false),
        }
    }

    pub fn blocklist(&self) -> Result<Vec<BlocklistEntry>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT id, kind, value, reason, created_at FROM blocklist
                 ORDER BY kind ASC, value ASC",
            )
            .map_err(map_err)?;
        let entries = stmt
            .query_map([], |row| {
                Ok(BlocklistEntry {
                    id: row.get(0)?,
                    kind: row.get(1)?,
                    value: row.get(2)?,
                    reason: row.get(3)?,
                    created_at: row.get(4)?,
                })
            })
            .map_err(map_err)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_err)?;
        Ok(entries)
    }

    // ---- Moderação da operadora (ticket #13, SPEC-011) ----------------

    /// Registra uma ação dela no diário de moderação. Append-only:
    /// desfazer uma ação é outra linha, nunca edição da anterior.
    pub fn record_moderation_action(
        &self,
        action: &str,
        target_kind: &str,
        target: &str,
        reason: Option<&str>,
        now: &str,
    ) -> Result<()> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO moderation_log (action, target_kind, target, reason, created_at)
             VALUES (?1,?2,?3,?4,?5)",
            params![action, target_kind, target, reason, now],
        )
        .map_err(map_err)?;
        Ok(())
    }

    /// Últimas ações de moderação, mais novas primeiro — a página de
    /// moderação da cliente lê daqui.
    pub fn moderation_log_recent(&self, limit: u32) -> Result<Vec<ModerationAction>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT id, action, target_kind, target, reason, created_at
                 FROM moderation_log ORDER BY id DESC LIMIT ?1",
            )
            .map_err(map_err)?;
        let actions = stmt
            .query_map(params![limit], |row| {
                Ok(ModerationAction {
                    id: row.get(0)?,
                    action: row.get(1)?,
                    target_kind: row.get(2)?,
                    target: row.get(3)?,
                    reason: row.get(4)?,
                    created_at: row.get(5)?,
                })
            })
            .map_err(map_err)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_err)?;
        Ok(actions)
    }

    /// Silencia um domínio (normalizado como na blocklist). Repetir
    /// atualiza o motivo, como no bloqueio.
    pub fn silence_domain(&self, domain: &str, reason: Option<&str>, now: &str) -> Result<()> {
        let domain = normalize_block_value("domain", domain);
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO silenced_domains (domain, reason, created_at)
             VALUES (?1,?2,?3)
             ON CONFLICT (domain) DO UPDATE SET reason = excluded.reason",
            params![domain, reason, now],
        )
        .map_err(map_err)?;
        Ok(())
    }

    pub fn unsilence_domain(&self, domain: &str) -> Result<bool> {
        let domain = normalize_block_value("domain", domain);
        let conn = self.lock()?;
        let changed = conn
            .execute(
                "DELETE FROM silenced_domains WHERE domain = ?1",
                params![domain],
            )
            .map_err(map_err)?;
        Ok(changed > 0)
    }

    pub fn is_domain_silenced(&self, domain: &str) -> Result<bool> {
        let domain = normalize_block_value("domain", domain);
        let conn = self.lock()?;
        let exists: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM silenced_domains WHERE domain = ?1)",
                params![domain],
                |row| row.get(0),
            )
            .map_err(map_err)?;
        Ok(exists)
    }

    /// O domínio de um identificador de ator (URI de actor, URL de
    /// perfil ou de source) está silenciado? É a consulta que a caixa
    /// unificada faz por reação.
    pub fn is_actor_domain_silenced(&self, actor_id: &str) -> Result<bool> {
        match host_of(actor_id) {
            Some(host) => self.is_domain_silenced(&host),
            None => Ok(false),
        }
    }

    pub fn silenced_domains(&self) -> Result<Vec<SilencedDomain>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT domain, reason, created_at FROM silenced_domains
                 ORDER BY domain ASC",
            )
            .map_err(map_err)?;
        let domains = stmt
            .query_map([], |row| {
                Ok(SilencedDomain {
                    domain: row.get(0)?,
                    reason: row.get(1)?,
                    created_at: row.get(2)?,
                })
            })
            .map_err(map_err)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_err)?;
        Ok(domains)
    }

    /// Varredura retroativa do bloqueio (SPEC-011): tombstoneia todas
    /// as reações **vivas** de um ator, casando pelo identificador
    /// nativo ou pela URL de perfil — as duas formas que a ingestão
    /// grava. Devolve quantas caíram. Desbloquear não desfaz isto:
    /// tombstone é também a garantia anti-ressurreição do ADR-004.
    pub fn tombstone_reactions_by_actor(&self, actor_id: &str, now: &str) -> Result<usize> {
        let conn = self.lock()?;
        let changed = conn
            .execute(
                "UPDATE reactions SET deleted_at = ?2
                 WHERE deleted_at IS NULL
                   AND (actor_native_id = ?1 OR actor_profile_url = ?1)",
                params![actor_id, now],
            )
            .map_err(map_err)?;
        Ok(changed)
    }

    /// Varredura retroativa do bloqueio de domínio: tombstoneia as
    /// reações vivas cujo ator (identificador nativo ou perfil) mora
    /// no domínio. O casamento de host é feito em Rust com a mesma
    /// regra de `is_blocked`, para não divergir por SQL aproximado.
    pub fn tombstone_reactions_by_domain(&self, domain: &str, now: &str) -> Result<usize> {
        let domain = normalize_block_value("domain", domain);
        let live = self.recent_reaction_records(u32::MAX, None, false)?;
        let mut fallen = 0;
        for record in live {
            let actor = &record.reaction.actor;
            let from_domain = [actor.native_id.as_deref(), actor.profile_url.as_deref()]
                .into_iter()
                .flatten()
                .any(|id| host_of(id).as_deref() == Some(domain.as_str()));
            if from_domain
                && self.delete_reaction_at(
                    record.reaction.protocol,
                    &record.reaction.external_id,
                    now,
                )?
            {
                fallen += 1;
            }
        }
        Ok(fallen)
    }

    /// Cancela as entregas pendentes para um domínio (bloqueio,
    /// SPEC-011): itens `pending`/`failed` da fila cujo destino mora
    /// no domínio viram `dead` com o motivo em `last_error`. Item em
    /// envio (`sending`) não é interrompido no meio — a próxima
    /// tentativa já não existe porque o worker o conclui ou ele cai
    /// aqui na próxima passada de bloqueio. Devolve quantos cancelou.
    pub fn cancel_queue_items_for_domain(
        &self,
        domain: &str,
        reason: &str,
        now: &str,
    ) -> Result<usize> {
        let domain = normalize_block_value("domain", domain);
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT id, destination FROM federation_queue
                 WHERE status IN ('pending','failed')",
            )
            .map_err(map_err)?;
        let candidates = stmt
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(map_err)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_err)?;
        drop(stmt);
        let mut cancelled = 0;
        for (id, destination) in candidates {
            // Destino AP é `ap:{inbox}#{atividade}` e webmention é
            // `webmention-out:{target}`: nos dois formatos a URL do
            // destino vem embutida e `host_of` extrai o host dela
            // (ele corta no primeiro `://`, prefixo não atrapalha).
            let hit = host_of(&destination).as_deref() == Some(domain.as_str());
            if hit {
                cancelled += conn
                    .execute(
                        "UPDATE federation_queue
                         SET status = 'dead', lease_until = NULL,
                             lease_owner = NULL, last_error = ?2,
                             updated_at = ?3
                         WHERE id = ?1 AND status IN ('pending','failed')",
                        params![id, reason, now],
                    )
                    .map_err(map_err)?;
            }
        }
        Ok(cancelled)
    }

    /// Guarda o `Follow` pendente na íntegra (aprovação manual, #9):
    /// aprovar/rejeitar depois precisa embutir a atividade original
    /// no `Accept`/`Reject`, e ela não se reconstrói com id chutado.
    pub fn save_pending_follow(
        &self,
        actor_uri: &str,
        activity_json: &str,
        received_at: &str,
    ) -> Result<()> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO ap_pending_follows (actor_uri, activity_json, received_at)
             VALUES (?1,?2,?3)
             ON CONFLICT (actor_uri) DO UPDATE SET
                 activity_json = excluded.activity_json,
                 received_at = excluded.received_at",
            params![actor_uri, activity_json, received_at],
        )
        .map_err(map_err)?;
        Ok(())
    }

    pub fn pending_follow(&self, actor_uri: &str) -> Result<Option<String>> {
        let conn = self.lock()?;
        let activity = conn
            .query_row(
                "SELECT activity_json FROM ap_pending_follows WHERE actor_uri = ?1",
                params![actor_uri],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_err)?;
        Ok(activity)
    }

    pub fn clear_pending_follow(&self, actor_uri: &str) -> Result<bool> {
        let conn = self.lock()?;
        let changed = conn
            .execute(
                "DELETE FROM ap_pending_follows WHERE actor_uri = ?1",
                params![actor_uri],
            )
            .map_err(map_err)?;
        Ok(changed > 0)
    }

    pub fn actor_profile(&self) -> Result<Option<ActorProfile>> {
        let conn = self.lock()?;
        let profile = conn
            .query_row(
                "SELECT handle, display_name, summary, avatar_url, base_url,
                        ap_actor_uri, ap_public_key_pem, ap_key_id,
                        ap_key_algorithm, extensions_json, updated_at
                 FROM actor_profile WHERE id = 1",
                [],
                |row| {
                    let extensions: String = row.get(9)?;
                    Ok(ActorProfile {
                        handle: row.get(0)?,
                        display_name: row.get(1)?,
                        summary: row.get(2)?,
                        avatar_url: row.get(3)?,
                        base_url: row.get(4)?,
                        ap_actor_uri: row.get(5)?,
                        ap_public_key_pem: row.get(6)?,
                        ap_key_id: row.get(7)?,
                        ap_key_algorithm: row.get(8)?,
                        extensions: serde_json::from_str(&extensions)
                            .unwrap_or(serde_json::Value::Null),
                        updated_at: row.get(10)?,
                    })
                },
            )
            .optional()
            .map_err(map_err)?;
        Ok(profile)
    }

    pub fn save_actor_profile(&self, profile: &ActorProfile) -> Result<()> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO actor_profile
                 (id, handle, display_name, summary, avatar_url, base_url,
                  ap_actor_uri, ap_public_key_pem, ap_key_id, ap_key_algorithm,
                  extensions_json, updated_at)
             VALUES (1,?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)
             ON CONFLICT (id) DO UPDATE SET
                 handle = excluded.handle,
                 display_name = excluded.display_name,
                 summary = excluded.summary,
                 avatar_url = excluded.avatar_url,
                 base_url = excluded.base_url,
                 ap_actor_uri = excluded.ap_actor_uri,
                 ap_public_key_pem = excluded.ap_public_key_pem,
                 ap_key_id = excluded.ap_key_id,
                 ap_key_algorithm = excluded.ap_key_algorithm,
                 extensions_json = excluded.extensions_json,
                 updated_at = excluded.updated_at",
            params![
                profile.handle,
                profile.display_name,
                profile.summary,
                profile.avatar_url,
                profile.base_url,
                profile.ap_actor_uri,
                profile.ap_public_key_pem,
                profile.ap_key_id,
                profile.ap_key_algorithm,
                serde_json::to_string(&profile.extensions).map_err(json_err)?,
                profile.updated_at,
            ],
        )
        .map_err(map_err)?;
        Ok(())
    }

    /// Hash Argon2id (PHC) da senha da operadora, ou `None` se ainda não
    /// definida. A senha em si nunca é guardada (ADR-005).
    pub fn operator_password_hash(&self) -> Result<Option<String>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT password_hash FROM operator_auth WHERE id = 1",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_err)
    }

    pub fn save_operator_password_hash(&self, hash: &str, updated_at: &str) -> Result<()> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO operator_auth (id, password_hash, updated_at)
             VALUES (1, ?1, ?2)
             ON CONFLICT (id) DO UPDATE SET
                 password_hash = excluded.password_hash,
                 updated_at = excluded.updated_at",
            params![hash, updated_at],
        )
        .map_err(map_err)?;
        Ok(())
    }

    /// Registra evento de identidade (`setup`, `key_rotation`,
    /// `password_change`, `password_reset`) no diário auditável.
    pub fn record_identity_event(
        &self,
        kind: &str,
        detail: Option<&str>,
        created_at: &str,
    ) -> Result<()> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO identity_events (kind, detail, created_at) VALUES (?1,?2,?3)",
            params![kind, detail, created_at],
        )
        .map_err(map_err)?;
        Ok(())
    }

    pub fn identity_events(&self) -> Result<Vec<IdentityEvent>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT id, kind, detail, created_at FROM identity_events
                 ORDER BY id ASC",
            )
            .map_err(map_err)?;
        let events = stmt
            .query_map([], |row| {
                Ok(IdentityEvent {
                    id: row.get(0)?,
                    kind: row.get(1)?,
                    detail: row.get(2)?,
                    created_at: row.get(3)?,
                })
            })
            .map_err(map_err)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_err)?;
        Ok(events)
    }
}

/// Evento do diário de identidade: setup, rotação de chave, troca de senha.
/// Nunca carrega segredo, só o fato e metadados públicos (key_id, algoritmo).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IdentityEvent {
    pub id: i64,
    pub kind: String,
    pub detail: Option<String>,
    pub created_at: String,
}

const REACTION_COLUMNS: &str = "id, entry_id, protocol, external_id, reaction_type, \
    actor_native_id, actor_name, actor_handle, actor_profile_url, \
    actor_avatar_url, content_html, parent_reaction_id, created_at, ingested_at, held";

const QUEUE_COLUMNS: &str = "id, entry_id, protocol, destination, payload_json, \
    status, attempts, next_retry_at, lease_until, lease_owner, last_error, \
    created_at, updated_at";

fn save_entry_tx(conn: &Connection, entry: &UniversalEntry) -> Result<()> {
    // Payload canônico sem o `syndicated`: as URLs são derivadas dos
    // registros na leitura (a tabela `syndications` é a única verdade),
    // para não existirem duas verdades. Os registros em si NÃO são
    // escritos a partir da entrada — quem grava registro usa a porta
    // `record_syndication` (SPEC-026, D2).
    let mut payload = entry.clone();
    payload.syndicated.clear();
    let payload_json = serde_json::to_string(&payload).map_err(json_err)?;
    conn.execute(
        "INSERT INTO entries
             (id, slug, canonical_url, entry_type, visibility, title,
              published_at, updated_at, deleted_at, payload_json)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,NULL,?9)
         ON CONFLICT (id) DO UPDATE SET
             slug = excluded.slug,
             canonical_url = excluded.canonical_url,
             entry_type = excluded.entry_type,
             visibility = excluded.visibility,
             title = excluded.title,
             published_at = excluded.published_at,
             updated_at = excluded.updated_at,
             payload_json = excluded.payload_json",
        params![
            entry.id,
            entry.slug,
            entry.canonical_url,
            entry.entry_type.as_str(),
            entry.visibility.as_str(),
            entry.title,
            entry.published_at,
            entry.updated_at,
            payload_json,
        ],
    )
    .map_err(map_err)?;
    Ok(())
}

fn upsert_syndication(conn: &Connection, entry_id: &str, record: &SyndicationRecord) -> Result<()> {
    conn.execute(
        "INSERT INTO syndications
             (entry_id, protocol, external_id, external_cid, public_url, status, synced_at)
         VALUES (?1,?2,?3,?4,?5,?6,?7)
         ON CONFLICT (entry_id, protocol, external_id) DO UPDATE SET
             external_id = excluded.external_id,
             external_cid = excluded.external_cid,
             public_url = excluded.public_url,
             status = excluded.status,
             synced_at = excluded.synced_at",
        params![
            entry_id,
            record.protocol.as_str(),
            record.external_id,
            record.external_cid,
            record.public_url,
            record.status.as_str(),
            record.synced_at,
        ],
    )
    .map_err(map_err)?;
    Ok(())
}

fn load_entry(
    conn: &Connection,
    condition: &str,
    params: impl rusqlite::Params,
) -> Result<Option<UniversalEntry>> {
    let payload: Option<String> = conn
        .query_row(
            &format!(
                "SELECT payload_json FROM entries
                 WHERE {condition} AND deleted_at IS NULL"
            ),
            params,
            |row| row.get(0),
        )
        .optional()
        .map_err(map_err)?;
    let Some(payload) = payload else {
        return Ok(None);
    };
    let mut entry: UniversalEntry = serde_json::from_str(&payload).map_err(json_err)?;
    entry.syndicated = derive_syndicated(&load_syndications(conn, &entry.id)?);
    Ok(Some(entry))
}

/// Como `load_entry`, mas sem o filtro de `deleted_at` — e
/// devolvendo o carimbo junto, para a leitura de gestão distinguir
/// viva de tombstone (SPEC-018).
fn load_entry_including_deleted(
    conn: &Connection,
    condition: &str,
    params: impl rusqlite::Params,
) -> Result<Option<(UniversalEntry, Option<String>)>> {
    let row: Option<(String, Option<String>)> = conn
        .query_row(
            &format!("SELECT payload_json, deleted_at FROM entries WHERE {condition}"),
            params,
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(map_err)?;
    let Some((payload, deleted_at)) = row else {
        return Ok(None);
    };
    let mut entry: UniversalEntry = serde_json::from_str(&payload).map_err(json_err)?;
    entry.syndicated = derive_syndicated(&load_syndications(conn, &entry.id)?);
    Ok(Some((entry, deleted_at)))
}

/// O fato público da sindicação (D2): as URLs das cópias **publicadas**
/// da entrada. `public_url` quando existe; senão o `external_id`, quando
/// ele próprio é uma URL http(s) — a mesma seleção que a renderização
/// fazia sobre os registros, agora na derivação do campo da entrada.
fn derive_syndicated(records: &[SyndicationRecord]) -> Vec<String> {
    records
        .iter()
        .filter(|record| record.status == SyndicationStatus::Published)
        .filter_map(|record| {
            let candidate = record
                .public_url
                .as_deref()
                .unwrap_or(record.external_id.as_str());
            let trimmed = candidate.trim();
            let lower = trimmed.to_ascii_lowercase();
            if lower.starts_with("https://") || lower.starts_with("http://") {
                Some(trimmed.to_string())
            } else {
                None
            }
        })
        .collect()
}

fn load_syndications(conn: &Connection, entry_id: &str) -> Result<Vec<SyndicationRecord>> {
    let mut stmt = conn
        .prepare(
            "SELECT protocol, external_id, external_cid, public_url, status, synced_at
             FROM syndications WHERE entry_id = ?1 ORDER BY protocol ASC, rowid ASC",
        )
        .map_err(map_err)?;
    let records = stmt
        .query_map(params![entry_id], |row| {
            let protocol: String = row.get(0)?;
            let status: String = row.get(4)?;
            Ok((
                protocol,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<String>>(3)?,
                status,
                row.get::<_, String>(5)?,
            ))
        })
        .map_err(map_err)?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(map_err)?;
    records
        .into_iter()
        .map(
            |(protocol, external_id, external_cid, public_url, status, synced_at)| {
                Ok(SyndicationRecord {
                    protocol: protocol_from_str(&protocol)?,
                    external_id,
                    external_cid,
                    public_url,
                    status: syndication_status_from_str(&status)?,
                    synced_at,
                })
            },
        )
        .collect()
}

fn protocol_from_str(value: &str) -> Result<Protocol> {
    Ok(match value {
        "activity_pub" => Protocol::ActivityPub,
        "indie_web" => Protocol::IndieWeb,
        "nostr" => Protocol::Nostr,
        "at_proto" => Protocol::AtProto,
        "twtxt" => Protocol::Twtxt,
        "garden" => Protocol::Garden,
        "local" => Protocol::Local,
        other => {
            return Err(CoreError::Storage(format!(
                "protocolo desconhecido no banco: {other}"
            )))
        }
    })
}

fn syndication_status_from_str(value: &str) -> Result<SyndicationStatus> {
    Ok(match value {
        "pending" => SyndicationStatus::Pending,
        "published" => SyndicationStatus::Published,
        "failed" => SyndicationStatus::Failed,
        "deleted" => SyndicationStatus::Deleted,
        other => {
            return Err(CoreError::Storage(format!(
                "status de sindicação desconhecido: {other}"
            )))
        }
    })
}

fn reaction_type_from_str(value: &str) -> Result<ReactionType> {
    Ok(match value {
        "like" => ReactionType::Like,
        "reply" => ReactionType::Reply,
        "repost" => ReactionType::Repost,
        "quote" => ReactionType::Quote,
        "bookmark" => ReactionType::Bookmark,
        "mention" => ReactionType::Mention,
        "rsvp" => ReactionType::Rsvp,
        other => {
            return Err(CoreError::Storage(format!(
                "tipo de reação desconhecido: {other}"
            )))
        }
    })
}

fn row_to_reaction(row: &rusqlite::Row<'_>) -> rusqlite::Result<UniversalReaction> {
    // Protocolo/tipo inválidos no banco viram erro de leitura na conversão
    // posterior; aqui guardamos o texto e convertemos fora da closure.
    let protocol: String = row.get(2)?;
    let reaction_type: String = row.get(4)?;
    Ok(UniversalReaction {
        id: row.get(0)?,
        entry_id: row.get(1)?,
        protocol: protocol_from_str(&protocol).unwrap_or(Protocol::Local),
        external_id: row.get(3)?,
        reaction_type: reaction_type_from_str(&reaction_type).unwrap_or(ReactionType::Like),
        actor: ReactionActor {
            native_id: row.get(5)?,
            name: row.get(6)?,
            handle: row.get(7)?,
            profile_url: row.get(8)?,
            avatar_url: row.get(9)?,
        },
        content_html: row.get(10)?,
        parent_reaction_id: row.get(11)?,
        created_at: row.get(12)?,
        ingested_at: row.get(13)?,
    })
}

fn row_to_queue_item(row: &rusqlite::Row<'_>) -> rusqlite::Result<QueueItem> {
    let protocol: String = row.get(2)?;
    let status: String = row.get(5)?;
    Ok(QueueItem {
        id: row.get(0)?,
        entry_id: row.get(1)?,
        protocol: protocol_from_str(&protocol).unwrap_or(Protocol::Local),
        destination: row.get(3)?,
        payload_json: row.get(4)?,
        status: QueueStatus::from_str(&status).unwrap_or(QueueStatus::Pending),
        attempts: row.get(6)?,
        next_retry_at: row.get(7)?,
        lease_until: row.get(8)?,
        lease_owner: row.get(9)?,
        last_error: row.get(10)?,
        created_at: row.get(11)?,
        updated_at: row.get(12)?,
    })
}

fn row_to_remote_actor(row: &rusqlite::Row<'_>) -> rusqlite::Result<RemoteActor> {
    Ok(RemoteActor {
        actor_uri: row.get(0)?,
        inbox_url: row.get(1)?,
        shared_inbox_url: row.get(2)?,
        public_key_pem: row.get(3)?,
        public_key_id: row.get(4)?,
        name: row.get(5)?,
        handle: row.get(6)?,
        profile_url: row.get(7)?,
        avatar_url: row.get(8)?,
        fetched_at: row.get(9)?,
        updated_at: row.get(10)?,
    })
}

fn row_to_api_token(row: &rusqlite::Row<'_>) -> rusqlite::Result<ApiToken> {
    let scopes_json: String = row.get(3)?;
    Ok(ApiToken {
        id: row.get(0)?,
        name: row.get(1)?,
        token_hash: row.get(2)?,
        scopes: serde_json::from_str(&scopes_json).unwrap_or_default(),
        created_at: row.get(4)?,
        last_used_at: row.get(5)?,
        revoked_at: row.get(6)?,
        origin: row.get(7)?,
        client_id: row.get(8)?,
    })
}

fn row_to_auth_code(row: &rusqlite::Row<'_>) -> rusqlite::Result<AuthCode> {
    let scopes_json: String = row.get(3)?;
    Ok(AuthCode {
        code_hash: row.get(0)?,
        client_id: row.get(1)?,
        redirect_uri: row.get(2)?,
        scopes: serde_json::from_str(&scopes_json).unwrap_or_default(),
        code_challenge: row.get(4)?,
        created_at: row.get(5)?,
        expires_at: row.get(6)?,
        used_at: row.get(7)?,
    })
}

fn normalize_block_value(kind: &str, value: &str) -> String {
    if kind == "domain" {
        value.trim().trim_end_matches('.').to_lowercase()
    } else {
        value.trim().to_string()
    }
}

/// Host de uma URI/URL, em minúsculas e sem porta. Sem crate de URL: o
/// formato esperado é `esquema://host/...` ou `host/...`.
fn host_of(actor_id: &str) -> Option<String> {
    let rest = actor_id.split("://").nth(1).unwrap_or(actor_id);
    let host = rest.split('/').next()?.split('@').next_back()?;
    let host = host.split(':').next()?.trim_end_matches('.');
    if host.is_empty() || !host.contains('.') {
        return None;
    }
    Some(host.to_lowercase())
}

impl EntryRepository for SqliteStore {
    async fn save(&self, entry: &UniversalEntry) -> Result<()> {
        self.save_entry(entry)
    }

    async fn find_by_id(&self, id: &str) -> Result<Option<UniversalEntry>> {
        self.entry_by_id(id)
    }

    async fn find_by_slug(&self, slug: &str) -> Result<Option<UniversalEntry>> {
        self.entry_by_slug(slug)
    }

    async fn find_by_canonical_url(&self, url: &str) -> Result<Option<UniversalEntry>> {
        self.entry_by_canonical_url(url)
    }

    async fn list_recent(&self, limit: u32) -> Result<Vec<UniversalEntry>> {
        self.recent_entries(limit)
    }

    async fn resolve_syndication(
        &self,
        protocol: Protocol,
        external_id: &str,
    ) -> Result<Option<String>> {
        SqliteStore::resolve_syndication(self, protocol, external_id)
    }

    async fn resolve_syndication_cid(
        &self,
        protocol: Protocol,
        external_cid: &str,
    ) -> Result<Option<String>> {
        SqliteStore::resolve_syndication_cid(self, protocol, external_cid)
    }

    async fn record_syndication(&self, entry_id: &str, record: &SyndicationRecord) -> Result<()> {
        SqliteStore::record_syndication(self, entry_id, record)
    }
}

impl ReactionRepository for SqliteStore {
    async fn upsert(&self, reaction: &UniversalReaction) -> Result<()> {
        self.upsert_reaction(reaction)
    }

    async fn delete_by_external(&self, protocol: Protocol, external_id: &str) -> Result<bool> {
        self.delete_reaction_at(protocol, external_id, &now_rfc3339())
    }

    async fn find_by_external(
        &self,
        protocol: Protocol,
        external_id: &str,
    ) -> Result<Option<UniversalReaction>> {
        self.reaction_by_external(protocol, external_id)
    }

    async fn list_for_entry(&self, entry_id: &str) -> Result<Vec<UniversalReaction>> {
        self.reactions_for_entry(entry_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc3339_de_epocas_conhecidas() {
        assert_eq!(rfc3339_from_unix(0), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339_from_unix(1_700_000_000), "2023-11-14T22:13:20Z");
        assert_eq!(rfc3339_from_unix(1_735_689_600), "2025-01-01T00:00:00Z");
    }

    #[test]
    fn host_extrai_de_uri_e_url() {
        assert_eq!(
            host_of("https://Mastodon.Exemplo:8443/users/maria").as_deref(),
            Some("mastodon.exemplo")
        );
        assert_eq!(host_of("did:plc:abc123"), None);
    }
}
