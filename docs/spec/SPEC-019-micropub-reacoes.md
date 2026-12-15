# SPEC-019: Micropub — reações próprias

Ticket #43, quarta fatia do plano Micropub (#40 criação de
note/article → #41 mídia/foto → #42 update/delete/`q=source` →
**#43 reply/like/repost/bookmark**). As fatias anteriores
abriram a porta para posts comuns; esta abre para as reações
que a operadora faz a partir da própria casa, mirando uma URL
externa. É o lado de saída das interações: a reação nasce aqui,
com endereço canônico próprio, e o mundo é avisado pelos
caminhos que o painel já usa.

A regra das fatias anteriores continua inteira: **o Micropub é
outra porta para o mesmo miolo, nunca um caminho paralelo**.
A borda traduz a propriedade Micropub para o
`InteractionContext` do `EntryDraft`; quem valida, persiste,
monta a URL canônica e dispara os efeitos é o mesmo
`compose::create_entry` do compositor do painel. Nenhum efeito
novo nasce nesta fatia.

## Autenticação e escopo

Criar reação é criar post: `POST /micropub` segue atrás de
`authorize_api(state, headers, SCOPE_POST_WRITE)`, antes do
parsing — a régua da SPEC-015, sem variante local. Sem token
válido, `401 invalid_token`; token sem `post:write`, `403
insufficient_scope`. Vale token de qualquer origem (`api` ou
`indieauth`), porque o cofre é um só.

## Propriedades e tipos

Cada propriedade de interação declara o alvo externo e escolhe
o tipo da entrada:

| Propriedade Micropub | `EntryType` | Campo de `InteractionContext` |
|---|---|---|
| `in-reply-to` | `Reply` | `interaction.in_reply_to` |
| `like-of` | `Like` | `interaction.like_of` |
| `repost-of` | `Repost` | `interaction.repost_of` |
| `bookmark-of` | `Bookmark` | `interaction.bookmark_of` |

Formatos:

- **Form-encoded**: campos `in-reply-to`, `like-of`,
  `repost-of` e `bookmark-of`. Repetir o mesmo campo declara
  vários alvos do mesmo tipo, como a propriedade em lista da
  spec; valores vazios são descartados antes da validação.
- **JSON**: `properties` com as mesmas chaves, cada uma em
  lista (ou valor único, tratado como lista de um, como as
  demais propriedades desta porta). Vale o texto puro de cada
  item — objeto sem `value` textual não declara alvo.

Os demais campos da criação continuam disponíveis e seguem
para o mesmo rascunho: `content` é o corpo, `name` é título
opcional (inclusive no reply), `summary`, `category`,
`published`, `visibility` e `photo` funcionam como nas fatias
anteriores. **A propriedade de interação manda no tipo**: um
reply com `name` continua `Reply` (não vira article), e um
like com `content` continua `Like` (não vira note) — quem
classifica é o alvo declarado, como no compositor do painel,
onde o tipo escolhido manda os alvos para o campo certo.

Uma entrada tem um tipo só, então **duas famílias de interação
no mesmo pedido são conflito**: `in-reply-to` junto de
`like-of`, por exemplo, volta `400 invalid_request` nomeado e
nada é criado. Escolher uma em silêncio descartaria a outra
reação que o cliente declarou; preservar as duas num tipo só
mentiria sobre o que a entrada é. Vários alvos da **mesma**
família, ao contrário, são uma reação só com vários alvos e
são preservados na lista do contexto.

## Validação

Quem valida é o validador do core, na criação compartilhada —
nenhuma checagem nova mora na borda:

- `Reply`: alvo em `in_reply_to` **e** corpo são obrigatórios;
  reply sem corpo (ou sem alvo) é recusado.
- `Like`, `Repost`, `Bookmark`: só o alvo é obrigatório;
  sem alvo (ou com todos os valores vazios) é recusado.

A recusa volta `400 invalid_request` com a mensagem legível do
validador, no formato de erro Micropub/OAuth de sempre — e
nada é gravado, como em toda criação desta porta.

## URL canônica

A reação é uma entrada como as outras: o `create_entry` gera
slug único (de `name`, senão do corpo; like/repost/bookmark
sem nenhum dos dois caem no slug de reserva do miolo, com
sufixo de unicidade) e monta a URL na coleção do tipo —
`/replies/{slug}`, `/likes/{slug}`, `/reposts/{slug}`,
`/bookmarks/{slug}`. Sucesso é `201 Created` com `Location`
nessa URL, sem corpo, como nas demais criações.

## Efeitos de saída: paridade com o painel

Publicada uma reação viva, `publish_effects` dispara o que o
tipo já dispara pelo compositor — esta fatia não adiciona nem
remove efeito:

- **Webmention de saída**: os alvos de interação entram nos
  alvos de saída da entrada (`outbound_targets` já coleta os
  quatro campos do contexto), um item `webmention-out:{alvo}`
  na fila por alvo externo, atrás da guarda de renderização
  pública e da blocklist de sempre.
- **ActivityPub**: o adapter monta `Create` para o reply (com
  `inReplyTo` sobre o alvo), `Like` para o like e `Announce`
  para o repost, e a entrega é enfileirada para as seguidoras
  aceitas pelo caminho único `enqueue_entry_delivery`.
- **Bookmark não federa**: `is_federatable` o exclui desde a
  decisão fechada do adapter AP — criar bookmark pelo Micropub
  enfileira a webmention de saída, mas **nenhum** item
  ActivityPub nasce dele. A página canônica e o registro local
  existem normalmente; é a federação que não acontece.

## Descoberta (`q=config`)

A lista `post-types` ganha os quatro tipos, com as
propriedades que os definem (`in-reply-to`, `like-of`,
`repost-of`, `bookmark-of`) e as comuns que a criação aceita —
um cliente que descobre pela configuração passa a saber que
pode postar reações por esta porta, não só posts comuns.

## Fora desta fatia

- Página canônica para reações **de terceiros** (as que chegam
  de fora) é o #32; aqui a página é a da entrada própria, que o
  renderizador já serve para qualquer tipo da primeira fatia.
- Relay entre protocolos é dos #33–#35.
- Editar a interação de um post existente segue fora do
  update do #42, como lá ficou registrado.
