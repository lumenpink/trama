> **Nota (2026-12-13):** a parte de deploy edge/Cloudflare deste ADR foi
> abandonada por decisão da Lumen — ver ADR-006. O esquema SQLite segue como
> referência, a revisar contra as specs.

ADR-002: Persistência Agnóstica (SQLite / D1), Armazenamento de Mídia e Deploy Click-and-Go na Cloudflare
Status: Proposto
Data: 2026-11-22

Contexto
O Trama será escrito em Rust e precisa atender a dois cenários de uso sem duplicar código de domínio:

Usuárias técnicas: Execução de um binário único em VPS ou servidor local (ex.: Debian com systemd/Docker e SQLite em arquivo local).
Usuárias não técnicas: Instalação quase imediata ("click-and-go") em camada gratuita sem a necessidade de gerenciar ambientes Linux, DNS manual complexo ou instâncias separadas de banco de dados.

A infraestrutura da Cloudflare oferece uma camada gratuita robusta para este segundo perfil:

Cloudflare Workers: Execução serverless via WebAssembly/Rust (usando worker-rs).
Cloudflare D1: Banco de dados relacional distribuído baseado em SQLite.
Cloudflare R2: Armazenamento de objetos de alta disponibilidade compatível com a API S3.
Cron Triggers: Agendadores de tarefas para rotinas em segundo plano.

Decisão
1. Núcleo Agnóstico ao Runtime (Core Crate)
O motor de domínio (contendo UniversalEntry, UniversalReaction, serialização de adapters e validação criptográfica) será compilado como um crate Rust puro (no_std quando aplicável ou sem dependências diretas de tokio e syscalls de sistema operacional).
2. Abstração Fina de Banco e Mídia (Traits Repository e BlobStore)
A camada de infraestrutura implementará contratos genéricos adaptados ao ambiente de execução:

Componente
Ambiente VPS / Local
Ambiente Cloudflare Workers
Banco de Dados
SQLite nativo via sqlx ou rusqlite
Cloudflare D1 (dialeto SQLite)
Armazenamento de Mídia
Sistema de Arquivos local ou MinIO/S3
Cloudflare R2
Execução de Background
Threads/Tasks em loop continuo (tokio)
Invocações via Cron Triggers
3. Empacotamento Click-and-Go
Disponibilizar um botão "Deploy to Cloudflare" no repositório principal e um instalador interativo de linha de comando CLI. O instalador automatiza:

Provisionamento dos recursos no D1 e R2.
Geração e armazenamento de segredos criptográficos (chaves de assinatura ActivityPub, Nostr e credenciais ATProto).
Configuração e vínculo automático de rotas de domínio.

Esquema Relacional Base (Dialeto SQLite / D1)
Abaixo consta a definição DDL completa do banco de dados, desenhada para compatibilidade estrita entre SQLite local e Cloudflare D1.l
-- Tabela entries: Armazena a entidade canônica UniversalEntry
CREATE TABLE IF NOT EXISTS entries (
id TEXT PRIMARY KEY, -- UUID v7
slug TEXT NOT NULL UNIQUE,
canonical_url TEXT NOT NULL UNIQUE,
entry_type TEXT NOT NULL CHECK (
entry_type IN (
'note', 'article', 'photo', 'audio', 'video',
'reply', 'like', 'repost', 'bookmark', 'review',
'read', 'event', 'rsvp', 'checkin', 'listen', 'watch'
)
),
visibility TEXT NOT NULL DEFAULT 'public',
title TEXT,
summary TEXT,
body_markdown TEXT NOT NULL,
language TEXT DEFAULT 'pt-BR',
published_at TEXT NOT NULL,
updated_at TEXT,
payload_json TEXT NOT NULL -- Extensões de nicho: review, event, audioMeta, location, interaction
);

CREATE INDEX IF NOT EXISTS idx_entries_published_at ON entries(published_at DESC);
CREATE INDEX IF NOT EXISTS idx_entries_entry_type ON entries(entry_type);

-- Tabela syndications: Mapeia publicações para identificadores externos nos protocolos de borda
CREATE TABLE IF NOT EXISTS syndications (
id TEXT PRIMARY KEY,
entry_id TEXT NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
protocol TEXT NOT NULL CHECK (
protocol IN ('activitypub', 'bluesky', 'nostr', 'webmention', 'twtxt', 'garden')
),
external_id TEXT NOT NULL, -- URI AP, at:// URI, hex event id Nostr, URL destino
external_cid TEXT, -- CID do ATProto ou hash de verificação
status TEXT NOT NULL DEFAULT 'published' CHECK (status IN ('pending', 'published', 'failed')),
synced_at TEXT NOT NULL
);

-- Resolução reversa instantânea de reações e buscas por protocolo
CREATE UNIQUE INDEX IF NOT EXISTS idx_syndications_protocol_external
ON syndications(protocol, external_id);

CREATE INDEX IF NOT EXISTS idx_syndications_entry_id
ON syndications(entry_id);

-- Tabela reactions: Armazena interações recebidas (UniversalReaction) unificadas
CREATE TABLE IF NOT EXISTS reactions (
id TEXT PRIMARY KEY, -- UUID v7
entry_id TEXT NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
protocol TEXT NOT NULL,
external_id TEXT NOT NULL,
reaction_type TEXT NOT NULL CHECK (
reaction_type IN ('like', 'reply', 'repost', 'quote', 'bookmark')
),
actor_name TEXT,
actor_handle TEXT,
actor_url TEXT,
actor_avatar TEXT,
content_html TEXT,
parent_reaction_id TEXT REFERENCES reactions(id),
created_at TEXT NOT NULL,
ingested_at TEXT NOT NULL,
raw_payload TEXT
);

-- Deduplicação estrita de interações recebidas
CREATE UNIQUE INDEX IF NOT EXISTS idx_reactions_protocol_external
ON reactions(protocol, external_id);

CREATE INDEX IF NOT EXISTS idx_reactions_entry_id
ON reactions(entry_id);

-- Tabela federation_queue: Fila durável para envio assíncrono (outbox POSSE) e retry com backoff
CREATE TABLE IF NOT EXISTS federation_queue (
id TEXT PRIMARY KEY,
entry_id TEXT NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
target_protocol TEXT NOT NULL,
payload_json TEXT NOT NULL,
attempts INTEGER NOT NULL DEFAULT 0,
next_retry_at TEXT NOT NULL,
last_error TEXT
);

CREATE INDEX IF NOT EXISTS idx_federation_queue_retry
ON federation_queue(next_retry_at, attempts);

---

## Limitações Reais da Cloudflare e Contornos Arquiteturais

### 1. WebSockets Persistentes (Nostr Relays)
* **Limitação:** O Cloudflare Workers não mantém conexões WebSocket de saída abertas de forma indefinida como um *daemon* contínuo.
* **Contorno:** 
  * **Saída:** Publicação de eventos via conexões WebSocket efêmeras de curta duração ou intermédio por pontes HTTP-to-Nostr.
  * **Entrada:** Utilização de Cron Triggers (ex.: intervalos de 5 a 15 minutos) executando o ciclo rápido `REQ` -> `EOSE` -> `CLOSE` nos relays configurados.

### 2. Assinaturas Criptográficas e Tempo de CPU
* **Limitação:** A camada gratuita do Workers impõe um limite estrito de tempo de CPU por requisição (10 ms no *free tier*). Cálculo de chaves RSA em Wasm/software puro excede essa cota.
* **Contorno:** Delegar a computação pesada de assinaturas (Ed25519 ou RSA-2048) para a API **WebCrypto nativa** do runtime (`crypto.subtle`), evitando o custo de processamento dentro da instância Wasm ao assinar pacotes ActivityPub e Nostr.

### 3. Processamento Pesado de Mídia (Vídeo/Áudio)
* **Limitação:** Ambientes Workers não possuem suporte para execução do binário `ffmpeg` ou utilitários pesados de mídia.
* **Contorno:** O upload é realizado diretamente para o Cloudflare R2 por meio de URLs pré-assinadas (*presigned URLs*). A transcodificação de mídia, quando necessária, deve ocorrer no lado do cliente (navegador ou CLI) antes da transmissão do payload.

---

## Consequências e Árvore de Decisão para a Natasha

                ┌─────────────────────────────────────────┐
                │       Qual o perfil de execução?       │
                └────────────────────┬────────────────────┘
                                     │
                ┌────────────────────┴────────────────────┐
                ▼                                         ▼
     [ Usuária Técnica / VPS ]                 [ Instalação Click-and-Go ]
                │                                         │
                ▼                                         ▼
  ┌───────────────────────────┐             ┌───────────────────────────┐
  │ Binário único em Rust     │             │ Wasm via worker-rs        │
  │ SQLite local em disco     │             │ Cloudflare D1 (SQLite)    │
  │ FS local ou S3 p/ mídia   │             │ Cloudflare R2 p/ mídia    │
  │ Loop continuo em bg       │             │ Cron Triggers p/ filas    │
  └───────────────────────────┘             └───────────────────────────┘

### Regras de Ouro para a Implementação

1. **Isolamento do Core:** Nenhuma crate incluída no núcleo da aplicação pode depender do OpenSSL nativo ou de gerenciamento direto de threads do sistema operacional.
2. **Compatibilidade Criptográfica:** Toda a camada de criptografia deve ser abstraída por *traits* compatíveis com Rust puro ou mapeadas para WebCrypto.
3. **Portabilidade total:** A lógica de negócio permanece idêntica independente da escolha entre VPS própria ou a infraestrutura serverless da Cloudflare.
