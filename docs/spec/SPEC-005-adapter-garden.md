SPEC-005: Adapter Blog & Jardim Digital (crates/trama-adapter-garden)
Status: Especificado
Crate: crates/trama-adapter-garden
Dependência única interna: trama-core
1. Modelo Mental do Blog & Jardim Digital (Markdown + Frontmatter + Grafo)
Diferente das redes sociais baseadas em stream cronológico efêmero, um Blog / Jardim Digital trata cada publicação como um documento durável, legível por humanos em texto puro (CommonMark + YAML Frontmatter) e conectado a outros nós por links bidirecionais ([[wikilinks]] ou links relativos).

O crates/trama-adapter-garden cumpre dois papéis simultâneos:

Saída (Exportação / Publicação POSSE): materializa qualquer UniversalEntry em um arquivo .md limpo com frontmatter estruturado, pronto para ser consumido por geradores estáticos (como Tachinha, Zola, Hugo) ou aberto diretamente no Obsidian/Neovim.
Entrada / Ingestão (Bidirecional): permite editar arquivos .md localmente no jardim digital e sincronizá-los de volta para o banco do Trama (entries), disparando atualizações nas redes sindicalizadas quando aplicável.
2. Estrutura de Diretórios e Convenção de Arquivos
A organização no disco/repositório segue uma hierarquia previsível derivada de entry_type e slug:

garden/
├── notes/          # entry_type: note, photo, audio, video
├── articles/       # entry_type: article
├── library/        # entry_type: review, read, listen, watch
├── bookmarks/      # entry_type: bookmark, like, repost
├── events/         # entry_type: event, rsvp, checkin
└── feeds/          # artefatos gerados (atom.xml, rss.xml, jsonfeed.json)

Nome do arquivo: <YYYY-MM-DD>-<slug>.md para itens datados em fluxo (notes/, bookmarks/) e <slug>.md para páginas atemporais/evolutivas do jardim (articles/, library/).
Slugs imutáveis: uma vez criado, o slug não deve mudar silenciosamente ao editar o title, preservando permalinks externos e citações recebidas.
3. Contrato do Frontmatter YAML Canônico
Todo arquivo gerado ou lido pelo adapter obedece a um esquema YAML determinístico (campos ordenados, sem chaves nulas ruidosas):

---
id: "019354a2-7c10-7b20-8f12-3456789abcde"
slug: "arquitetura-trama"
type: "article"
title: "Por que descartamos um proxy monolítico no Trama"
summary: "Notas de arquitetura sobre entidade canônica e adapters de borda."
published_at: "2026-11-22T16:40:00Z"
updated_at: "2026-11-22T17:10:00Z"
visibility: "public"
language: "pt-BR"
tags:
  - "arquitetura"
  - "fediverso"
  - "rust"
canonical_url: "https://lumen.pink/articles/arquitetura-trama"
syndication:
  - "https://bsky.app/profile/lumen.pink/post/..."
  - "nostr:note1..."

growth_stage: "evergreen" # opcional no jardim: seedling | budding | evergreen
|---|
Regras de Serialização de Corpo (body_markdown)
Corpo limpo em CommonMark: o conteúdo Markdown do UniversalEntry é gravado sem wrappers HTML proprietários.
Anexos (attachments):
Se o corpo ainda não referenciar a mídia inline, o adapter insere um bloco padrão no topo ou rodapé (![alt](url) para imagens, ou link/player semântico para áudio/vídeo).
Interações externas (interaction):
Para tipos como reply, like, repost, bookmark ou rsvp, o frontmatter grava explicitamente in_reply_to, like_of, repost_of, bookmark_of ou rsvp_status para que o gerador de site renderize os links microformats2 (u-in-reply-to, u-like-of, etc.) na página HTML final.
4. Grafo do Jardim: Wikilinks ([[slug]]) e Backlinks
Um jardim digital depende de conexões internas entre notas sem quebrar a leitura fora do Obsidian:

Extração na escrita/leitura: o adapter varre o body_markdown procurando padrões [[slug]] ou [[slug|Texto Exibido]].
Normalização para publicação web/federação:
Ao gravar no jardim (.md), preserva a sintaxe [[slug]] para navegação nativa em editores locais.
Ao projetar para web pública, RSS/Atom ou outros adapters (ActivityPub, Bluesky, Nostr), o trama-core / adapter converte [[slug|Texto]] em link Markdown padrão [Texto](https://lumen.pink/<caminho>/<slug>) (ou remove os colchetes se o destino for rascunho privado visibility != "public"!).
Cálculo de Backlinks: mantém um índice leve de arestas (source_entry_id -> target_slug) no banco SQLite/D1 para exibir "Referenciado por" no rodapé de cada página do jardim sem varrer todos os arquivos a cada request.
5. Feeds Sindicáveis Nativos (RSS 2.0, Atom 1.0 e JSON Feed 1.1)
Além dos arquivos Markdown, o trama-adapter-garden gera os feeds clássicos da web aberta a partir das entries públicas:

/feed.xml (Atom 1.0 completo com HTML renderizado do Markdown).
/rss.xml (RSS 2.0 para compatibilidade legada).
/feed.json (JSON Feed 1.1 com suporte nativo a anexos de áudio/vídeo e tags).
6. Execução em VPS vs. Cloudflare Workers (ADR-002 / ADR-003)
Em VPS / Servidor Local (trama-server / trama-cli): grava e lê diretamente no sistema de arquivos local (std::fs / tokio::fs), podendo rodar trama garden sync via watcher, cron ou hook pós-commit do Git (ex.: repositório no Forgejo/Gambi).
Na Cloudflare Workers (trama-edge): como Workers não têm disco local persistente, o adapter grava os arquivos .md e feeds no bucket Cloudflare R2 (via trait BlobStore) ou dispara commit via API REST do Forgejo/GitHub quando configurado.
7. Armadilhas e Decisões para a Natasha
Vazamento de wikilinks privados: nunca resolver [[nota-privada]] para uma URL pública nem vazar o título de uma nota com visibility == "private" ao renderizar HTML ou feeds externos; renderizar apenas como texto simples sem link.
Conflito de edição bidirecional (Banco vs. Arquivo .md): usar updated_at em UTC como critério de desempate e gravar o hash SHA-256 do último arquivo sincronizado na tabela syndications (external_cid), evitando re-disparar federação POSSE quando apenas metadados internos de organização do jardim (como growth_stage) forem alterados.
Zero dependência de OS no crate: crates/trama-adapter-garden apenas serializa/parseia strings Markdown + YAML e resolve caminhos lógicos; toda escrita física em disco ou R2 passa pelas traits de fronteira do trama-core.
