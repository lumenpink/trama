# ADR-006: Decisões de escopo, runtime e fonte da verdade

Status: Aceito
Data: 2026-12-13

## Contexto

O Trama foi desenhado em conversa com a Gemini e documentado no Google Drive
(ADR-001 a ADR-005, SPEC-000 a SPEC-007, novembro de 2026). Na revisão de
2026-12-13, a Lumen corrigiu o enquadramento: o servidor social anterior não
existe mais e foi aceito como perdido; os requisitos são ideias lapidáveis; a
primeira cliente é ela mesma, projetando com outras demandas em mente, sem
overengineering. As perguntas e recomendações completas estão em
`docs/DECISOES-2026-12-13.md`.

## Decisões

1. **IndieWeb e ActivityPub são os passageiros de primeira classe.** O Trama
   nasceu pensando na IndieWeb; o foco da primeira fatia é esse par. Nostr,
   ATProto e twtxt são adapters futuros, recursos extras.
2. **Cloudflare abandonada.** Sem Workers, D1, R2 ou WebCrypto: as ações
   longas (entrega para muitas inboxes, polling, verificação de webmention,
   mídia) não combinam com o edge. Runtime único, binário próprio com SQLite
   local. Isto supersede a parte de deploy do ADR-002 e remove a restrição
   Wasm/`?Send` do core, que só existia pelo edge. O core continua puro e sem
   tokio/sqlx, por modularidade.
3. **O banco do Trama é a fonte da verdade.** Nada de pasta de Markdown
   sincronizando. O gerador de site a partir de `.md` e a integração com o
   Obsidian eram o desenho antigo e ficam superseded. No futuro, um plugin do
   Mocambo pode ler o banco e montar uma pasta via WebDAV, como visão dos
   dados, não como sincronização.
4. **Independente e desacoplado.** O Trama roda sozinho; interações com os
   outros apps são recursos extras. Única exceção: o Joaju, motor de geração
   de documentos a partir de Markdown, roda integrado como biblioteca embutida.
5. **Identidades novas**, geradas do zero no setup. Nada de ressuscitar
   actor, chaves ou seguidoras do servidor perdido.
6. **Tipos da primeira fatia:** note, article, photo, reply, like, repost,
   bookmark. O modelo genérico de post permanece, pensado para adaptar a
   outros modelos e protocolos depois.
7. **Cliente base por enquanto** (web renderizada no servidor, senha forte,
   tokens para CLI). Micropub fica para depois, mesmo com a IndieWeb em
   primeira classe; Passkeys e PWA offline também esperam uso pedindo.
8. **Mídia local, ao lado do banco**, com redimensionamento e remoção de EXIF
   no upload. Mocambo como BlobStore é adapter futuro.
9. **Moderação já de saída, com toda a certeza.** Blocklist de domínios e
   atores e visibilidade desde a primeira fatia. Foi o erro do Hubzilla, o
   sistema que tentou agregar todos os serviços sem isso.
10. **Documentos moram neste repo**, junto do código. Google Drive abandonado
    para este projeto.

## Consequências e árvore de decisão para a Natasha

- Se uma spec antiga (SPEC-000 a SPEC-007) conflitar com este ADR, vale este
  ADR; a spec deve ser revisada quando o adapter correspondente entrar em
  implementação, não antes.
- Se aparecer uma usuária não técnica real, o click-and-go se resolve com
  binário/Docker e instalador. Edge só volta à mesa com demanda concreta e
  uma resposta para as ações longas.
- Se a saudade do BookWyrm virar uso semanal, review/read entram como tipos
  com adapter; nostalgia sozinha não justifica.
- Adapter novo só depois do primeiro post real publicado e da primeira reação
  real agregada na fatia IndieWeb + ActivityPub.
