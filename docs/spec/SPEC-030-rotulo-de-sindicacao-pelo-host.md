# SPEC-030: Rótulo de sindicação IndieWeb derivado do host da URL

Ticket #85, defeito provado ao vivo em 2026-12-21: na entrada do
Nemo em blau.2lp.in, os 3 links de sindicação declarados via
Micropub (Instagram, Threads e Facebook) renderizam todos com o
rótulo "IndieWeb" — "Publicado também em: IndieWeb, IndieWeb e
IndieWeb".

## Causa

- O bloco de sindicação de `render_entry`
  (`crates/trama-adapter-indieweb/src/render.rs`) rotula cada
  link com `protocol_label(record.protocol)`.
- As cópias declaradas via Micropub nascem com protocolo
  `indie_web` (trama#76, SPEC-028): o protocolo diz *como* a
  cópia foi declarada, não *onde* ela está. O nome do serviço
  não existe em campo nenhum do `SyndicationRecord` — nem no
  Micropub nem no microformats2 a propriedade `syndication`
  carrega nome, só URLs.
- A SPEC-007 já desenha esse rodapé com nomes de serviço
  ("Publicado também em: Mastodon · Bluesky · Nostr · Twtxt").

## Contrato

- Pra registros de protocolo `indie_web`, o rótulo do link
  `u-syndication` deriva do **host da URL exibida** (a mesma
  URL que vira o `href`: `public_url`, com o `external_id` como
  reserva, já filtrada por `safe_http_url`):
  - host `instagram.com` ou subdomínio dele → `Instagram`;
  - host `threads.com`, `threads.net` ou subdomínio → `Threads`;
  - host `facebook.com` ou subdomínio → `Facebook`;
  - qualquer outro host → o próprio host, sem esquema, porta
    ou caminho.
- Pros demais protocolos, o rótulo segue `protocol_label`,
  inalterado. O rótulo de origem das **reações**
  (`render_reactions`) também não muda: lá o protocolo é a
  origem de verdade.
- `rel="syndication"` e a classe `u-syndication` não mudam.
- A comparação de host é insensível a caixa e ignora a porta.

## Decisões recusadas

- **Guardar o nome do serviço no `SyndicationRecord`**: campo
  novo no domínio e na escrita do Micropub pra um dado que a
  URL já carrega; a spec do Micropub não tem onde declará-lo.
- **Rótulo = domínio inteiro sempre** (sem tabela de nomes):
  "www.instagram.com" é pior de ler que "Instagram", e a
  SPEC-007 pede nomes de serviço.
- **Mudar também o rótulo das reações**: lá `protocol_label`
  está certo — a reação nasce de um protocolo, não de uma URL
  declarada.
