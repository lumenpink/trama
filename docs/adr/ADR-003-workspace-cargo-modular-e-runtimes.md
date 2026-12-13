ADR-003: Workspace Cargo Modular, Traits de Fronteira e Execução em Instâncias Ultraleves (OCI Always Free / VPS / Edge)
Status: Aceito
Data: 2026-11-22
Contexto
O Trama precisa rodar em três perfis de infraestrutura sem fragmentar a base de código nem exigir hardware pesado:

Instâncias VPS mínimas: Como OCI Always Free AMD E2.1.Micro com 1 GB RAM / 1 OCPU ou Ampere ARM64, além de servidores domésticos antigos.
Ambientes Serverless / Edge: Cloudflare Workers + D1 + R2 para adoção click-and-go por pessoas não técnicas.
Ambiente local / CLI: Para inspeção, sincronização e testes determinísticos.

Um binário Rust monolítico compilado com alocador enxuto e SQLite embarcado consome tipicamente entre 12 MB e 30 MB de RSS em repouso, cabendo com folga até mesmo em máquinas com 512 MB ou 1 GB de RAM.
Decisão
Estruturar o repositório como um Cargo Workspace dividido em camadas estritas com fronteiras via traits e feature flags de compilação:
1. Estrutura de Crates
Crate
Escopo e Responsabilidades
Dependências Críticas
crates/trama-core
Domínio puro e agnóstico ao runtime. Contém UniversalEntry, UniversalReaction, parser/normalizador Markdown (CommonMark), validação e normalização de UniversalEntry já tipada, validadores de esquema e definições das traits de fronteira (EntryRepository, ReactionRepository, BlobStore, Signer, HttpClient).
Zero dependência de tokio, axum, sqlx ou syscalls de sistema operacional.
crates/trama-adapter-activitypub
Serialização ActivityStreams 2.0 / JSON-LD, WebFinger, HTTP Signatures, inbox/outbox e mapeamentos de Note, Article, Image, Audio, Video, Review/Read, Event e Group.

Isolado por crate.

crates/trama-adapter-indieweb
Parsing e renderização microformats2 (h-entry), algoritmo post-type-discovery, endpoints Micropub e despacho/recebimento de Webmentions.
Isolado por crate.
crates/trama-adapter-nostr
Serialização de eventos Nostr (kind 1, 30023, 7, 6/16, 31923), cálculo de tags e assinatura Schnorr via trait Signer.
Isolado por crate.
crates/trama-adapter-atproto
Lexicons Bluesky (app.bsky.feed.post, like, repost), cálculo de byte-offsets para facets, CIDs e upload de blobs via trait BlobStore.
Isolado por crate.
crates/trama-adapter-twtxt
Geração append-only de feed texto puro (YYYY-MM-DDTHH:MM:SSZ\ttexto) e truncamento seguro com link canônico.
Isolado por crate.
crates/trama-adapter-garden
Geração e leitura de arquivos Markdown com frontmatter YAML, slugs estáveis e grafo de wikilinks/backlinks para blog e jardim digital.
Isolado por crate.

crates/trama-storage-sqlite
Implementação de persistência para SQLite nativo (via rusqlite ou sqlx com WAL mode) e sistema de arquivos local / S3 compatível.
rusqlite / sqlx
crates/trama-storage-cloudflare
Implementação das mesmas traits sobre Cloudflare D1, R2 e WebCrypto (crypto.subtle) para compilação wasm32-unknown-unknown.
wasm-bindgen, Web API
crates/trama-server
Binário nativo HTTP (axum + tokio single-thread ou multi-thread configurável) + scheduler interno para fila POSSE e polling de reações. Pensado para rodar como binário estático único (musl/glibc) com systemd ou container mínimo.
axum, tokio
crates/trama-edge
Entrypoint Wasm (worker-rs) expondo rotas HTTP e Cron Triggers para Cloudflare Workers.
worker-rs
crates/trama-cli
Ferramenta de linha de comando para migrações, backup/exportação em Markdown/JSON, diagnóstico de federação e provisionamento assistido.
clap
2. Contratos de Fronteira (Traits Principais)
EntryRepository: CRUD de UniversalEntry, resolução de slug e busca reversa por (protocol, external_id) na tabela de sindicações.
ReactionRepository: Inserção idempotente de UniversalReaction com deduplicação por (protocol, external_id) e consulta paginada agrupada por entry_id.
BlobStore: Gravação e recuperação de anexos binários retornando URI pública e hash SHA-256.
Signer: Assinatura e verificação criptográfica abstrata (suportando RSA-SHA256 / Ed25519 para ActivityPub, Schnorr secp256k1 para Nostr e K-256/P-256 para ATProto) sem prender o domínio à implementação de OpenSSL ou WebCrypto.
OutboundTransport: Cliente HTTP/WebSocket efêmero injetado nos adapters para permitir mocks determinísticos em testes unitários.
3. Restrições de Orçamento para Instâncias Mínimas (OCI Micro / 1 GB RAM)
Sem browser headless nem FFmpeg embarcado: O servidor não renderiza previews via Chromium nem transcodifica vídeo/áudio em memória.
SQLite em modo WAL com cache limitado: Configurar PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA cache_size = -8000; (8 MB de cache) para manter o consumo previsível.
Concorrência limitada na fila de saída: Semáforo explícito (ex.: máximo de 4 requisições HTTP de saída simultâneas) para evitar picos de memória durante broadcast de federação.
Compilação modular por feature flags: Permitir compilar o binário habilitando apenas os protocolos desejados (--features "activitypub indieweb nostr").
Alternativas Consideradas e Rejeitadas
Arquitetura de microsserviços separados por protocolo: Rejeitada porque múltiplos processos e filas externas (Redis/RabbitMQ) estourariam a RAM de instâncias gratuitas da OCI e complicariam a instalação para usuárias não técnicas.
Acoplar trama-core ao runtime tokio e sqlx: Rejeitado porque inviabilizaria a compilação limpa para WebAssembly na Cloudflare e dificultaria testes unitários puros.
Consequências e Árvore de Decisão para a Natasha
Para adicionar um novo protocolo no futuro: Criar um novo crate em crates/trama-adapter-<protocolo> dependendo apenas de trama-core, implementando OutboundAdapter e InboundAdapter, sem alterar o schema de entries ou reactions.
Para rodar na OCI Always Free (AMD 1 GB RAM ou ARM64): Compilar trama-server com feature flags enxutas e SQLite local; não instalar serviços auxiliares externos (Redis, Postgres, Elasticsearch).
Para rodar na Cloudflare (free tier): Usar trama-edge apontando para trama-core e os crates de adapters necessários (crates/trama-adapter-<protocolo>), substituindo apenas as implementações de Repository, BlobStore e Signer.
