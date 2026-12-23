//! Schema SQLite e migrações.
//!
//! Revisão do DDL do ADR-002 contra as specs e o ADR-006. O que mudou e por
//! quê, para a Natasha não precisar arqueologar:
//!
//! - Nomes de protocolo são os canônicos do core (`activity_pub`, `indie_web`,
//!   `at_proto`, ...), não os sinônimos do ADR-002 (`activitypub`, `bluesky`,
//!   `webmention`).
//! - `entries` guarda colunas para o que se consulta e ordena, e o
//!   `payload_json` canônico (o [`trama_core::UniversalEntry`] serializado,
//!   sem as sindicações) para o resto: round-trip completo sem uma coluna por
//!   campo de nicho, e consulta sem desserializar o mundo. As sindicações
//!   moram na tabela própria e são remontadas na leitura.
//! - Soft delete (`deleted_at`) em `entries` e tombstone em `reactions`:
//!   apagar não pode fazer a coisa ressuscitar no próximo polling (ADR-004).
//! - `syndications` nasceu com unicidade `(entry_id, protocol)`
//!   além de `(protocol, external_id)`; a migração 10 (#76,
//!   SPEC-028) alargou a chave para `(entry_id, protocol,
//!   external_id)` — várias cópias por protocolo na mesma
//!   entrada, resolvível de volta pela unicidade que ficou.
//! - `federation_queue` é por entrada + protocolo + destino (inbox no AP),
//!   com unicidade parcial entre itens ativos, status e lease para claim
//!   atômico do worker.
//! - Tabelas que as specs assumiam e o ADR-002 não tinha: `ap_followers`,
//!   `api_tokens`, `blocklist`, `actor_profile`.
//!
//! Migrações são uma lista ordenada de SQL embutido, aplicada em transação e
//! registrada em `schema_migrations` (e espelhada em `PRAGMA user_version`).
//! Migração nova entra no fim da lista, nunca editando uma já aplicada.

use rusqlite::Connection;

use crate::{map_err, Result};

/// Migrações em ordem. O índice + 1 é a versão do schema.
pub(crate) const MIGRATIONS: &[&str] = &[
    MIGRATION_1,
    MIGRATION_2,
    MIGRATION_3,
    MIGRATION_4,
    MIGRATION_5,
    MIGRATION_6,
    MIGRATION_7,
    MIGRATION_8,
    MIGRATION_9,
    MIGRATION_10,
    MIGRATION_11,
    MIGRATION_12,
    MIGRATION_13,
];

/// Backfeed (ticket #77, SPEC-032): as reações de silo moram na
/// mesma tabela, com o protocolo `backfeed:<silo>` — o CHECK
/// ganha a alternativa por padrão (`LIKE 'backfeed:%'`), já que
/// o silo é aberto. A tabela é recriada como nas migrações 3/10
/// também pela coluna nova: `held` marca a reação retida na
/// moderação (comentário de backfeed nasce retido até a
/// operadora aprovar; o resto nasce liberado, default 0 pras
/// linhas existentes). E nasce `reaction_versions`, o histórico
/// de conteúdos anteriores das reações editadas na origem (D2).
const MIGRATION_11: &str = r#"
CREATE TABLE reactions_new (
    id TEXT PRIMARY KEY,
    entry_id TEXT NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
    protocol TEXT NOT NULL
        CHECK (protocol IN (__PROTOCOLS__) OR protocol LIKE 'backfeed:%'),
    external_id TEXT NOT NULL,
    reaction_type TEXT NOT NULL
        CHECK (reaction_type IN ('like','reply','repost','quote','bookmark','mention','rsvp')),
    actor_native_id TEXT,
    actor_name TEXT,
    actor_handle TEXT,
    actor_profile_url TEXT,
    actor_avatar_url TEXT,
    content_html TEXT,
    parent_reaction_id TEXT REFERENCES reactions_new(id),
    created_at TEXT NOT NULL,
    ingested_at TEXT NOT NULL,
    raw_payload TEXT,
    deleted_at TEXT,
    held INTEGER NOT NULL DEFAULT 0,
    UNIQUE (protocol, external_id)
);
INSERT INTO reactions_new (
    id, entry_id, protocol, external_id, reaction_type,
    actor_native_id, actor_name, actor_handle, actor_profile_url,
    actor_avatar_url, content_html, parent_reaction_id,
    created_at, ingested_at, raw_payload, deleted_at, held
)
SELECT
    id, entry_id, protocol, external_id, reaction_type,
    actor_native_id, actor_name, actor_handle, actor_profile_url,
    actor_avatar_url, content_html, parent_reaction_id,
    created_at, ingested_at, raw_payload, deleted_at, 0
FROM reactions ORDER BY rowid;
DROP TABLE reactions;
ALTER TABLE reactions_new RENAME TO reactions;
CREATE INDEX idx_reactions_entry ON reactions(entry_id, created_at, id)
    WHERE deleted_at IS NULL;

CREATE TABLE reaction_versions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    reaction_id TEXT NOT NULL REFERENCES reactions(id) ON DELETE CASCADE,
    content_html TEXT,
    recorded_at TEXT NOT NULL
);
CREATE INDEX idx_reaction_versions_reaction
    ON reaction_versions(reaction_id, id);
"#;

/// Liberação das cópias declaradas de tombstones legados (ticket
/// #92, SPEC-033): antes do conserto, o soft delete não removia
/// as linhas `indie_web` da entrada apagada, e a UNIQUE
/// `(protocol, external_id)` as mantinha bloqueando qualquer
/// repost — foi o que travou a prova viva do Nemo. O
/// `delete_entry` passou a liberar na transição; esta migração
/// estabelece o mesmo invariante nos dados que já existiam:
/// tombstone não detém cópia declarada. Registros de pipeline
/// (outros protocolos) e entradas vivas não são tocados.
const MIGRATION_12: &str = r#"
DELETE FROM syndications
WHERE protocol = 'indie_web'
  AND entry_id IN (SELECT id FROM entries WHERE deleted_at IS NOT NULL);
"#;

/// Evento `password_reset` na trilha de identidade (ticket
/// #98, SPEC-023): o reset de senha grava um kind próprio, pra
/// auditoria distinguir reset de setup e de troca — mas o CHECK
/// da migração 2 só conhecia os três kinds originais. CHECK não
/// se altera no SQLite: a tabela é recriada com a lista nova,
/// copiando os eventos, como nas migrações 10/11.
const MIGRATION_13: &str = r#"
CREATE TABLE identity_events_new (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    kind TEXT NOT NULL CHECK (kind IN ('setup', 'key_rotation', 'password_change', 'password_reset')),
    detail TEXT,
    created_at TEXT NOT NULL
);
INSERT INTO identity_events_new (id, kind, detail, created_at)
SELECT id, kind, detail, created_at FROM identity_events ORDER BY id;
DROP TABLE identity_events;
ALTER TABLE identity_events_new RENAME TO identity_events;
"#;

/// Escrita da `syndication` pelo Micropub (ticket #76, SPEC-028):
/// uma entrada pode ter **várias** cópias sob o mesmo protocolo —
/// as URLs declaradas pela autora (POSSE retroativo) são N
/// registros `indie_web` na mesma entrada, e a SPEC-006 já previa
/// vários registros por entrada para os chunks de um fio. A chave
/// `(entry_id, protocol)` não comporta nenhuma das duas; a tabela
/// é recriada com a chave `(entry_id, protocol, external_id)`,
/// copiando os dados, como nas migrações 3/6/7. A unicidade
/// `(protocol, external_id)` — a resolução de volta — não muda.
const MIGRATION_10: &str = r#"
CREATE TABLE syndications_new (
    entry_id TEXT NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
    protocol TEXT NOT NULL CHECK (protocol IN (__PROTOCOLS__)),
    external_id TEXT NOT NULL,
    external_cid TEXT,
    public_url TEXT,
    status TEXT NOT NULL DEFAULT 'published'
        CHECK (status IN ('pending','published','failed','deleted')),
    synced_at TEXT NOT NULL,
    PRIMARY KEY (entry_id, protocol, external_id),
    UNIQUE (protocol, external_id)
);
INSERT INTO syndications_new
    (entry_id, protocol, external_id, external_cid, public_url, status, synced_at)
SELECT entry_id, protocol, external_id, external_cid, public_url, status, synced_at
FROM syndications;
DROP TABLE syndications;
ALTER TABLE syndications_new RENAME TO syndications;
CREATE INDEX idx_syndications_cid ON syndications(protocol, external_cid)
    WHERE external_cid IS NOT NULL;
"#;

/// IndieAuth (ticket #30, SPEC-014): o access token emitido pelo
/// token endpoint mora no mesmo cofre dos tokens de API, então a
/// tabela ganha a procedência: `origin` diz quem emitiu (`api`, a
/// CLI da operadora — o default que as linhas existentes recebem —
/// ou `indieauth`) e `client_id` guarda a URL do cliente IndieAuth
/// (NULL para token de API). Coluna nova com default constante:
/// nenhuma linha existente é reescrita.
const MIGRATION_9: &str = r#"
ALTER TABLE api_tokens ADD COLUMN origin TEXT NOT NULL DEFAULT 'api';
ALTER TABLE api_tokens ADD COLUMN client_id TEXT;
"#;

/// IndieAuth (ticket #29, SPEC-013): códigos de autorização do
/// endpoint de autorização. Só o SHA-256 do código mora no banco
/// (como nos `api_tokens`, ADR-005); o código em si aparece uma vez,
/// no redirect para o cliente. Vida curta (`expires_at` = criação +
/// 600s) e uso único (`used_at` carimbado no primeiro resgate — a
/// primitiva de resgate é da `trama-identity`, o endpoint HTTP é o
/// ticket #30).
const MIGRATION_8: &str = r#"
CREATE TABLE auth_codes (
    code_hash TEXT PRIMARY KEY,
    client_id TEXT NOT NULL,
    redirect_uri TEXT NOT NULL,
    scopes_json TEXT NOT NULL DEFAULT '[]',
    code_challenge TEXT NOT NULL,
    created_at TEXT NOT NULL,
    expires_at TEXT NOT NULL,
    used_at TEXT
);
CREATE INDEX idx_auth_codes_expires ON auth_codes(expires_at);
"#;

/// Moderação operável (ticket #13, SPEC-011): a visibilidade
/// `followers` entra no CHECK de `entries`. SQLite não altera CHECK,
/// então a tabela é recriada copiando os dados, como nas migrações
/// 3 e 4 — entradas e índices preservados.
const MIGRATION_6: &str = r#"
CREATE TABLE entries_new (
    id TEXT PRIMARY KEY,
    slug TEXT NOT NULL UNIQUE,
    canonical_url TEXT NOT NULL UNIQUE,
    entry_type TEXT NOT NULL CHECK (entry_type IN (
        'note','article','photo','audio','video','reply','like','repost',
        'bookmark','review','read','event','rsvp','checkin','listen','watch'
    )),
    visibility TEXT NOT NULL DEFAULT 'public'
        CHECK (visibility IN ('public','unlisted','private','federated_only','followers')),
    title TEXT,
    published_at TEXT NOT NULL,
    updated_at TEXT,
    deleted_at TEXT,
    payload_json TEXT NOT NULL
);
INSERT INTO entries_new SELECT * FROM entries ORDER BY rowid;
DROP TABLE entries;
ALTER TABLE entries_new RENAME TO entries;
CREATE INDEX idx_entries_published ON entries(published_at DESC, id DESC)
    WHERE deleted_at IS NULL;
CREATE INDEX idx_entries_type ON entries(entry_type) WHERE deleted_at IS NULL;
"#;

/// Moderação operável (ticket #13, SPEC-011): o diário de ações **da
/// operadora** (`moderation_log`, separado do diário de ingestão do
/// pipeline), os domínios **silenciados** (esconder da caixa sem
/// rejeitar nem apagar — tabela própria, não é blocklist) e o `Follow`
/// pendente guardado na íntegra, para aprovar/rejeitar depois com
/// `Accept`/`Reject` que embutem a atividade original.
const MIGRATION_7: &str = r#"
CREATE TABLE moderation_log (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    action TEXT NOT NULL CHECK (action IN (
        'block_actor','unblock_actor','block_domain','unblock_domain',
        'silence_domain','unsilence_domain','remove_reaction',
        'approve_follower','reject_follower'
    )),
    target_kind TEXT NOT NULL CHECK (target_kind IN ('actor','domain','reaction','follower')),
    target TEXT NOT NULL,
    reason TEXT,
    created_at TEXT NOT NULL
);
CREATE INDEX idx_moderation_log_recent ON moderation_log(id DESC);

CREATE TABLE silenced_domains (
    domain TEXT PRIMARY KEY,
    reason TEXT,
    created_at TEXT NOT NULL
);

CREATE TABLE ap_pending_follows (
    actor_uri TEXT PRIMARY KEY,
    activity_json TEXT NOT NULL,
    received_at TEXT NOT NULL
);
"#;

/// Pipeline único de reações (ticket #10, SPEC-008): diário de auditoria
/// da ingestão. Cada candidato que chega ao `ReactionIngestor` deixa uma
/// linha com o desfecho e o motivo — gravou, atualizou, ou descartou por
/// blocklist/alvo inexistente/eco/tombstone. Append-only, sem poda nesta
/// fatia: é a Natasha (e o cliente, #11) quem consulta, sem raspar log.
const MIGRATION_5: &str = r#"
CREATE TABLE reaction_ingest_log (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    protocol TEXT NOT NULL CHECK (protocol IN (__PROTOCOLS__)),
    external_id TEXT NOT NULL,
    outcome TEXT NOT NULL
        CHECK (outcome IN ('stored','updated','discarded','tombstoned')),
    reason TEXT,
    created_at TEXT NOT NULL
);
CREATE INDEX idx_ingest_log_reaction
    ON reaction_ingest_log(protocol, external_id, id);
"#;

/// ActivityPub entrada/entrega (ticket #9): cache de atores remotos (chave
/// pública, inbox, sharedInbox — o mínimo para verificar assinatura e
/// entregar, ADR-004), registro de atividades já processadas (idempotência
/// do inbox por id da atividade) e `federation_queue.entry_id` anulável:
/// entrega que não nasce de uma entrada (o `Accept` de um Follow) não tem
/// entrada para referenciar, e a FK obrigatória a impedia de entrar na
/// fila. A fila é recriada copiando os dados, como na migração 3.
const MIGRATION_4: &str = r#"
CREATE TABLE ap_remote_actors (
    actor_uri TEXT PRIMARY KEY,
    inbox_url TEXT NOT NULL,
    shared_inbox_url TEXT,
    public_key_pem TEXT NOT NULL,
    public_key_id TEXT,
    name TEXT,
    handle TEXT,
    profile_url TEXT,
    avatar_url TEXT,
    fetched_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE ap_processed_activities (
    activity_id TEXT PRIMARY KEY,
    activity_type TEXT NOT NULL,
    processed_at TEXT NOT NULL
);

CREATE TABLE federation_queue_new (
    id TEXT PRIMARY KEY,
    entry_id TEXT REFERENCES entries(id) ON DELETE CASCADE,
    protocol TEXT NOT NULL CHECK (protocol IN (__PROTOCOLS__)),
    destination TEXT NOT NULL DEFAULT '',
    payload_json TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending'
        CHECK (status IN ('pending','sending','done','failed','dead')),
    attempts INTEGER NOT NULL DEFAULT 0,
    next_retry_at TEXT NOT NULL,
    lease_until TEXT,
    lease_owner TEXT,
    last_error TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
INSERT INTO federation_queue_new SELECT * FROM federation_queue ORDER BY rowid;
DROP TABLE federation_queue;
ALTER TABLE federation_queue_new RENAME TO federation_queue;
CREATE UNIQUE INDEX idx_queue_active
    ON federation_queue(entry_id, protocol, destination)
    WHERE status IN ('pending','sending','failed');
CREATE INDEX idx_queue_due ON federation_queue(status, next_retry_at);
"#;

/// Webmention (ticket #7): `mention` e `rsvp` entram no vocabulário de
/// reações. SQLite não altera CHECK, então a tabela é recriada copiando os
/// dados — tombstones incluídos, que é justamente o que não pode se perder.
const MIGRATION_3: &str = r#"
CREATE TABLE reactions_new (
    id TEXT PRIMARY KEY,
    entry_id TEXT NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
    protocol TEXT NOT NULL CHECK (protocol IN (__PROTOCOLS__)),
    external_id TEXT NOT NULL,
    reaction_type TEXT NOT NULL
        CHECK (reaction_type IN ('like','reply','repost','quote','bookmark','mention','rsvp')),
    actor_native_id TEXT,
    actor_name TEXT,
    actor_handle TEXT,
    actor_profile_url TEXT,
    actor_avatar_url TEXT,
    content_html TEXT,
    parent_reaction_id TEXT REFERENCES reactions_new(id),
    created_at TEXT NOT NULL,
    ingested_at TEXT NOT NULL,
    raw_payload TEXT,
    deleted_at TEXT,
    UNIQUE (protocol, external_id)
);
INSERT INTO reactions_new SELECT * FROM reactions ORDER BY rowid;
DROP TABLE reactions;
ALTER TABLE reactions_new RENAME TO reactions;
CREATE INDEX idx_reactions_entry ON reactions(entry_id, created_at, id)
    WHERE deleted_at IS NULL;
"#;

/// Identidade e autenticação base (ticket #5): key_id/algoritmo da chave
/// pública AP no perfil, hash Argon2id da senha da operadora (nunca a senha,
/// nunca chave privada — ADR-005) e o diário de eventos de identidade
/// (setup, rotação de chave) para a Natasha auditar depois.
const MIGRATION_2: &str = r#"
ALTER TABLE actor_profile ADD COLUMN ap_key_id TEXT;
ALTER TABLE actor_profile ADD COLUMN ap_key_algorithm TEXT;

CREATE TABLE operator_auth (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    password_hash TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE identity_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    kind TEXT NOT NULL CHECK (kind IN ('setup', 'key_rotation', 'password_change')),
    detail TEXT,
    created_at TEXT NOT NULL
);
"#;

const PROTOCOLS: &str = "'activity_pub','indie_web','nostr','at_proto','twtxt','garden','local'";

const MIGRATION_1: &str = r#"
CREATE TABLE entries (
    id TEXT PRIMARY KEY,
    slug TEXT NOT NULL UNIQUE,
    canonical_url TEXT NOT NULL UNIQUE,
    entry_type TEXT NOT NULL CHECK (entry_type IN (
        'note','article','photo','audio','video','reply','like','repost',
        'bookmark','review','read','event','rsvp','checkin','listen','watch'
    )),
    visibility TEXT NOT NULL DEFAULT 'public'
        CHECK (visibility IN ('public','unlisted','private','federated_only')),
    title TEXT,
    published_at TEXT NOT NULL,
    updated_at TEXT,
    deleted_at TEXT,
    payload_json TEXT NOT NULL
);
CREATE INDEX idx_entries_published ON entries(published_at DESC, id DESC)
    WHERE deleted_at IS NULL;
CREATE INDEX idx_entries_type ON entries(entry_type) WHERE deleted_at IS NULL;

CREATE TABLE syndications (
    entry_id TEXT NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
    protocol TEXT NOT NULL CHECK (protocol IN (__PROTOCOLS__)),
    external_id TEXT NOT NULL,
    external_cid TEXT,
    public_url TEXT,
    status TEXT NOT NULL DEFAULT 'published'
        CHECK (status IN ('pending','published','failed','deleted')),
    synced_at TEXT NOT NULL,
    PRIMARY KEY (entry_id, protocol),
    UNIQUE (protocol, external_id)
);
CREATE INDEX idx_syndications_cid ON syndications(protocol, external_cid)
    WHERE external_cid IS NOT NULL;

CREATE TABLE reactions (
    id TEXT PRIMARY KEY,
    entry_id TEXT NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
    protocol TEXT NOT NULL CHECK (protocol IN (__PROTOCOLS__)),
    external_id TEXT NOT NULL,
    reaction_type TEXT NOT NULL
        CHECK (reaction_type IN ('like','reply','repost','quote','bookmark')),
    actor_native_id TEXT,
    actor_name TEXT,
    actor_handle TEXT,
    actor_profile_url TEXT,
    actor_avatar_url TEXT,
    content_html TEXT,
    parent_reaction_id TEXT REFERENCES reactions(id),
    created_at TEXT NOT NULL,
    ingested_at TEXT NOT NULL,
    raw_payload TEXT,
    deleted_at TEXT,
    UNIQUE (protocol, external_id)
);
CREATE INDEX idx_reactions_entry ON reactions(entry_id, created_at, id)
    WHERE deleted_at IS NULL;

CREATE TABLE federation_queue (
    id TEXT PRIMARY KEY,
    entry_id TEXT NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
    protocol TEXT NOT NULL CHECK (protocol IN (__PROTOCOLS__)),
    destination TEXT NOT NULL DEFAULT '',
    payload_json TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending'
        CHECK (status IN ('pending','sending','done','failed','dead')),
    attempts INTEGER NOT NULL DEFAULT 0,
    next_retry_at TEXT NOT NULL,
    lease_until TEXT,
    lease_owner TEXT,
    last_error TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
-- Um item ativo por entrada+protocolo+destino: retry não duplica publicação.
-- Item concluído/morto sai do índice e libera um novo (update/delete depois).
CREATE UNIQUE INDEX idx_queue_active
    ON federation_queue(entry_id, protocol, destination)
    WHERE status IN ('pending','sending','failed');
CREATE INDEX idx_queue_due ON federation_queue(status, next_retry_at);

CREATE TABLE ap_followers (
    actor_uri TEXT PRIMARY KEY,
    inbox_url TEXT NOT NULL,
    shared_inbox_url TEXT,
    state TEXT NOT NULL DEFAULT 'pending'
        CHECK (state IN ('pending','accepted','blocked')),
    followed_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX idx_followers_state ON ap_followers(state);

CREATE TABLE api_tokens (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    token_hash TEXT NOT NULL UNIQUE,
    scopes_json TEXT NOT NULL DEFAULT '[]',
    created_at TEXT NOT NULL,
    last_used_at TEXT,
    revoked_at TEXT
);

CREATE TABLE blocklist (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    kind TEXT NOT NULL CHECK (kind IN ('domain','actor')),
    value TEXT NOT NULL,
    reason TEXT,
    created_at TEXT NOT NULL,
    UNIQUE (kind, value)
);

CREATE TABLE actor_profile (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    handle TEXT NOT NULL,
    display_name TEXT,
    summary TEXT,
    avatar_url TEXT,
    base_url TEXT NOT NULL,
    ap_actor_uri TEXT,
    ap_public_key_pem TEXT,
    extensions_json TEXT NOT NULL DEFAULT '{}',
    updated_at TEXT NOT NULL
);
"#;

/// Aplica pragmas de conexão e migrações pendentes. Idempotente.
pub(crate) fn prepare(conn: &mut Connection) -> Result<()> {
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA foreign_keys = ON;
         PRAGMA cache_size = -8000;
         PRAGMA busy_timeout = 5000;",
    )
    .map_err(map_err)?;

    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
             version INTEGER PRIMARY KEY,
             applied_at TEXT NOT NULL
         );",
    )
    .map_err(map_err)?;

    let current: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
            [],
            |row| row.get(0),
        )
        .map_err(map_err)?;

    for (index, sql) in MIGRATIONS.iter().enumerate() {
        let version = index as i64 + 1;
        if version <= current {
            continue;
        }
        // O CHECK de protocolo é montado a partir da lista canônica para não
        // divergir do enum do core em silêncio numa migração futura.
        let sql = sql.replace("__PROTOCOLS__", PROTOCOLS);
        let tx = conn.transaction().map_err(map_err)?;
        tx.execute_batch(&sql).map_err(map_err)?;
        tx.execute(
            "INSERT INTO schema_migrations (version, applied_at) VALUES (?1, ?2)",
            rusqlite::params![version, crate::now_rfc3339()],
        )
        .map_err(map_err)?;
        tx.pragma_update(None, "user_version", version)
            .map_err(map_err)?;
        tx.commit().map_err(map_err)?;
    }
    Ok(())
}
