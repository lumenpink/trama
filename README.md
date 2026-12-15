# Trama

Motor canônico de publicação com **IndieWeb e ActivityPub como passageiros de
primeira classe**: uma identidade única, um objeto canônico de post
(`UniversalEntry`) guardado no banco do próprio Trama, e reações de todas as
redes agregadas de volta (`UniversalReaction`) — com moderação desde a saída.

Outros protocolos (Nostr, ATProto/Bluesky, twtxt/Yarn) entram como adapters de
borda, um crate por adapter, quando houver uso real. O modelo genérico de post
já nasce pensado para adaptar a outros modelos sem distorcer o núcleo.

## Princípios

- **Banco próprio é a fonte da verdade.** Nada de pasta de Markdown tentando
  sincronizar; exportação é visão, não sincronização.
- **Independente e desacoplado.** O Trama roda sozinho; interações com os outros
  apps do ecossistema são recursos extras, nunca dependência. Única exceção: o
  Joaju, motor de geração de documentos a partir de Markdown, roda integrado
  como biblioteca embutida.
- **Moderação desde a saída.** Blocklist de domínios e atores e visibilidade
  (public/unlisted/private) fazem parte da primeira fatia, não de uma fase futura.
- **Leve e modular.** Rust, SQLite local, mídia ao lado do banco, um runtime só
  (binário próprio). Sem edge, sem serviços auxiliares obrigatórios.
- **Primeira cliente é a autora**, projetando com outras demandas em mente, sem
  overengineering.

## Primeira fatia

IndieWeb (página canônica mf2, Webmention entrada/saída) + ActivityPub (um
actor, Note/Article/Image, inbox com like/reply/announce agregados), cliente
web base e os tipos note, article, photo, reply, like, repost e bookmark.
Micropub, Passkeys e PWA offline ficam para depois, quando houver uso pedindo.

## Como rodar

```sh
cargo build --release
export TRAMA_DB=/srv/trama/trama.db TRAMA_SECRETS_DIR=/srv/trama/secrets
export TRAMA_HANDLE=lumen TRAMA_BASE_URL=https://lumen.pink TRAMA_PASSWORD='<senha forte>'
target/release/trama-identity setup   # uma vez: identidade + chaves novas
target/release/trama-server           # serve em TRAMA_BIND (padrão 127.0.0.1:3000)
```

Guia completo de operação (variáveis, proxy reverso, backup de banco +
mídia + segredos) em `docs/OPERACAO.md`. O laudo da 0.1.0, com a prova
entre duas instâncias, está em `docs/LAUDO-0.1.0.md`.

## Documentação

- `docs/adr/` — decisões de arquitetura (ADR-001 a ADR-007). O ADR-002 está
  parcialmente superseded pelo ADR-006 no que toca a deploy edge/Cloudflare.
- `docs/spec/` — especificações do core, dos adapters e do cliente (SPEC-000 a
  SPEC-007), importadas do Google Drive em 2026-12-13 e a revisar contra as
  decisões do ADR-006.
- `docs/DECISOES-2026-12-13.md` — perguntas de decisão, recomendações e o que
  foi decidido, com o porquê de cada escolha.

## Nota para a Natasha

Os documentos em `docs/spec/` foram escritos antes das decisões de 2026-12-13 e
ainda carregam premissas abandonadas (Cloudflare edge, garden bidirecional,
PWA offline, Micropub cedo). Em caso de conflito, vale o ADR-006. Consulte os
ADRs para entender o porquê de cada escolha antes de alterar esquemas ou
adicionar adapters.

## Licença

GPLv3. Veja o arquivo [LICENSE](LICENSE).

Trama v0.1.0 • [GPL-3.0](LICENSE)

Trabalho em andamento fica nos tickets da forja: a meta da primeira fatia é a
issue #2, com subtickets atômicos #3 a #14, no ciclo DD-TDD da GOST/Lilya.
