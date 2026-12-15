# SPEC-016: Micropub — endpoint, descoberta e criação de note/article

Ticket #40, primeira fatia do plano Micropub (#40 criação → #41
endpoint de mídia → #42 update/delete/`q=source` → #43 reações). O
plano IndieAuth deixou a régua pronta (SPEC-015: `api_auth`, Bearer
e escopo sobre o cofre único) mas nenhuma rota de API com operação:
criar post era só fluxo do painel, atrás de sessão. Esta fatia é a
primeira porta com token — e é a porta por onde clientes Micropub
genéricos (e a Blau, com o token dela) publicam.

A regra que organiza a fatia: **o Micropub é outra porta de entrada
para o mesmo miolo, nunca um caminho paralelo**. A criação mora num
lugar só (`trama_server::compose`), e o compositor do painel e o
endpoint Micropub chamam a mesma função.

## Descoberta

A home anuncia `rel="micropub"` pelos dois canais de sempre: o
`Link` header combinado (junto de `webmention`,
`authorization_endpoint` e `token_endpoint`) e a tag `<link>` no
HTML, emitida pelo `page_shell` do adapter IndieWeb. O caminho é
constante do adapter (`MICROPUB_ENDPOINT_PATH` = `/micropub`, com
`micropub_url(base)`), a mesma fonte única dos demais endpoints —
header, HTML e rota consomem dela.

## Autenticação e escopo

`POST /micropub` passa pela régua da SPEC-015 antes de qualquer
parsing: `authorize_api(state, headers, SCOPE_POST_WRITE)`. Sem
token válido, `401 invalid_token`; com token sem `post:write`,
`403 insufficient_scope` — as respostas são as da régua, sem
variante local. Vale token de qualquer origem (`api` ou
`indieauth`), porque o cofre é um só.

`GET /micropub` (as consultas `q=`) autentica o Bearer pela mesma
régua (`authenticate_bearer`), sem exigir escopo específico:
descoberta de configuração é leitura da própria instância, e quem
confere escopo por operação é cada operação.

## Criação (`POST /micropub`)

Dois formatos de entrada, o mesmo destino:

- **Form-encoded**: `h=entry`, `name`, `content`, `category[]`
  (repetido; `category` repetido também é aceito), `published`,
  `visibility` — o essencial da spec Micropub para postar de
  qualquer cliente simples, inclusive `curl`.
- **JSON**: `{"type": ["h-entry"], "properties": {"name": [...],
  "content": [...], "category": [...], "published": [...]}}`.
  `content` pode ser texto puro ou objeto `{value, html}` — vale o
  `value` (o corpo do Trama é Markdown; HTML de cliente não vira
  corpo). `action` no corpo é de update/delete: fora desta fatia
  (#42), recusado com erro nomeado.

Tipo da entrada: `name` presente e não vazio → `article`; sem
`name` → `note`. É a convenção da própria spec Micropub para
distinguir os dois sem campo extra.

Campos aceitos nesta fatia: `name` (título), `content` (corpo
Markdown), `category` (tags), `published` (data de publicação,
quando o cliente a declara) e `visibility` (`public`, `unlisted`,
`followers`, `federated_only`, `private` — o mesmo vocabulário do
painel; ausente é `public`). Foto, resposta e interações são das
fatias seguintes (#41 mídia, #43 reações).

Sucesso: `201 Created` com `Location` = URL canônica do post
criado, sem corpo — a resposta que a spec Micropub define para
criação.

Erros, sempre JSON no formato Micropub/OAuth
(`{"error", "error_description"}`), sem vazar interno:

- validação do core (nota sem corpo, artigo sem título etc.):
  `400 invalid_request`, com a mensagem do validador — ela é
  legível e não expõe nada interno;
- formato de entrada irreconhecível (JSON malformado, `h`
  diferente de `entry`, tipo JSON diferente de `h-entry`):
  `400 invalid_request` nomeado;
- falha de gravação: `500 server_error`, descrição sóbria, sem o
  erro do banco.

Nada é gravado quando a validação falha: a criação compartilhada
valida antes de persistir, como o painel sempre fez.

## O miolo compartilhado (`trama_server::compose`)

A criação vivia acoplada ao handler do compositor
(`admin::compose_submit`): montar a `UniversalEntry`, gerar slug
único, montar a URL canônica, validar pelo core, gravar e disparar
os efeitos de publicação (webmention de saída + entrega
ActivityPub). A extração move esse miolo para
`create_entry(state, draft)`:

- `EntryDraft` é a entrada neutra: tipo, título, resumo, corpo,
  tags, anexos, contexto de interação, visibilidade, rascunho e
  data de publicação — o que qualquer porta precisa declarar, sem
  vocabulário de formulário nem de protocolo.
- `create_entry` monta a entrada (id, slug único a partir de
  título ou corpo, URL canônica), enriquece mídia local, valida
  com `EntryValidator`, grava com `save_entry` e, se a entrada é
  viva, chama `publish_effects` — as mesmas funções que o painel
  já usava, movidas sem mudança de comportamento.
- O painel passa a montar o `EntryDraft` a partir do `EntryForm`
  (`draft_from_form`, que é o antigo `apply_form` devolvendo o
  rascunho em vez de mutar a entrada) e a tratar o erro como
  sempre tratou: validação volta ao formulário com 422, gravação
  com 500. O Micropub monta o mesmo `EntryDraft` a partir do
  pedido e traduz o erro para o formato da spec.

## Consultas (`GET /micropub?q=...`)

- `q=config`: `200` com a configuração da instância — nesta fatia,
  os tipos de post suportados (`post-types`: note e article, com
  as propriedades de cada um). **Sem `media-endpoint`**: ele só
  entra quando o endpoint de mídia existir (#41); anunciar antes
  seria mentir para o cliente.
- `q` ausente ou sem suporte (`source`, `syndicate-to` etc.):
  `400 invalid_request` nomeando a consulta — `q=source` é do #42
  e não finge existir aqui.

## Fora desta fatia

- Endpoint de mídia e `photo[]` na criação: #41.
- Update, delete e `q=source`: #42.
- Criar reply/like/repost/bookmark pelo Micropub: #43.
- Syndication targets (`syndicate-to`): sem destino configurado
  na instância, não anunciado.

## Aceite (o do ticket, em testes de integração)

- Note e article criados por form-encoded e por JSON com token
  IndieAuth `post:write` aparecem na página canônica, na home e
  no feed, como os do painel.
- Sem token: `401`. Token de outro escopo: `403`. Erro de
  validação: `400` e nada é criado.
- Home anuncia `rel="micropub"` no header e no HTML;
  `q=config` responde sem `media-endpoint`; `q` desconhecida é
  erro nomeado.
