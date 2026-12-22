# SPEC-031: Micropub `q=source` sem URL lista as publicações

Ticket #87, cobrança da Lumen em 2026-12-21: o suporte a
Micropub tem que permitir listar as publicações antigas e
editar — editar já existe (#42, SPEC-018); listar, não.

## Causa

- No `micropub_query` (`crates/trama-server/src/micropub.rs`),
  o ramo `q=source` exige o parâmetro `url` e devolve
  `invalid_request` ("parâmetro url ausente na consulta
  q=source") quando ele falta.
- Na spec do Micropub, `GET ?q=source` **sem** `url` devolve
  as publicações recentes de quem chama: é o caminho pelo
  qual os clientes descobrem o que existe pra editar.

## Contrato

- `GET /micropub?q=source` sem `url` responde 200 com
  `{"items": [...]}`: as entradas **vivas** do tenant (a
  store é por tenant), mais recentes primeiro
  (`published_at DESC, id DESC`, a ordem das leituras
  recentes da casa).
- Cada item é o mesmo objeto do `q=source` unitário —
  `{"type": ["h-entry"], "properties": {...}}`, montado pela
  mesma função — **mais** a propriedade `url` com a URL
  canônica da entrada: sem ela o cliente não tem como
  endereçar a edição daquele item. O `q=source` unitário
  não muda.
- Entradas apagadas (soft delete) ficam fora. Todas as
  visibilidades vivas entram, inclusive privada e
  não-listada: é a lista de gestão da autora, que edita
  também o que não é público.
- Paginação: `limit` (padrão 20, teto 100) e `offset`
  (padrão 0), inteiros sem sinal; valor inválido é erro de
  parse da consulta (400), como qualquer parâmetro mal
  formado. A página é cortada no SQL (`LIMIT`/`OFFSET`),
  nunca em memória.
- Escopo: o mesmo do `q=source` unitário, `post:write` —
  listar é gestão, como buscar um post pra editar.
- A leitura ganha o método `recent_entries_page(limit,
  offset)` na `SqliteStore`, espelho do `recent_entries`
  com `OFFSET`.

## Decisões recusadas

- **Reusar `entries_by_visibility`**: a consulta da outbox
  filtra por visibilidade; a lista de gestão não filtra —
  enumerar as visibilidades pra fingir "todas" é volta à
  toa com a semântica errada.
- **Paginar em memória** sobre `recent_entries(limit +
  offset)`: lê sem teto conforme o offset cresce; a casa
  pagina no SQL (`entries_by_visibility` é o precedente).
- **Incluir `url` também no `q=source` unitário**: muda uma
  resposta existente sem necessidade — quem busca por URL
  já sabe o endereço; a lista é quem precisa dele por item.
