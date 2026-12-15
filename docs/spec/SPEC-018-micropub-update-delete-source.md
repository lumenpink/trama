# SPEC-018: Micropub — update, delete/undelete e `q=source`

Ticket #42, terceira fatia do plano Micropub (#40 criação →
#41 endpoint de mídia → **#42 update/delete/`q=source`** → #43
reações). As fatias anteriores criaram a porta de entrada
(`POST /micropub` sobre o miolo `compose::create_entry`) e o
endpoint de mídia; o endpoint respondia a `action` com erro
nomeado — "é a fatia do #42" — e só conhecia `q=config`. Esta
fatia completa o ciclo de vida do post pela API: editar, excluir,
restaurar e consultar a representação de origem.

A regra das fatias anteriores vale de novo, sem exceção:
**o Micropub é outra porta para o mesmo miolo, nunca um caminho
paralelo**. Update cai no mesmo `apply_draft` + validação do core
+ `publish_effects` da edição do painel; delete cai no mesmo
caminho da exclusão do painel (atividade Delete montada com a
entrada viva, soft delete, entrega enfileirada); undelete é o
espelho do soft delete no storage. Painel e API não divergem em
validação, persistência nem federação.

## Autenticação e escopo

Tudo nesta fatia é gestão de post, e gestão é `post:write`: as
três ações do `POST /micropub` e o `q=source` passam por
`authorize_api(state, headers, SCOPE_POST_WRITE)` — a régua da
SPEC-015, sem variante local. Sem token válido, `401
invalid_token`; token sem o escopo, `403 insufficient_scope`. O
`q=config` continua como estava: leitura de descoberta da própria
instância, só com Bearer válido, sem escopo específico.

## Despacho por `action`

`POST /micropub` sem `action` é criação (#40), sem mudança. Com
`action`, o mesmo endpoint despacha:

- form-encoded: campo `action` (`update`, `delete`, `undelete`)
  e campo `url` com a URL canônica do post;
- JSON: `{"action": "update"|"delete"|"undelete", "url": "...",
  ...}`.

`action` com outro valor é `400 invalid_request` nomeado. A URL
identifica o post pela URL canônica exata (`entry_by_canonical_url`):
URL de fora da instância, de post inexistente ou de outra natureza
é o mesmo erro nomeado — `400 invalid_request`, sem efeito
colateral nenhum.

## Update

Corpo, nos dois formatos da spec Micropub:

- JSON: `{"action": "update", "url": ..., "replace": {...},
  "add": {...}, "delete": {...}}` — `replace`/`add` são mapas de
  propriedade para lista de valores; `delete` é mapa de
  propriedade para lista de valores a remover, ou lista de nomes
  de propriedade a remover inteiras.
- Form-encoded: pares `replace[prop]=valor`,
  `replace[prop][]=valor`, `add[prop]=...`, `delete[prop]=valor`
  (repetidos para vários valores); `delete[prop]=` com valor
  vazio remove a propriedade inteira.

Propriedades editáveis — o mesmo vocabulário da criação (#40/#41):
`name`, `content`, `summary`, `category`, `published`,
`visibility` e `photo` (valor texto é a URL; objeto
`{"value", "alt"}` carrega o alt, como na criação). Propriedade
fora desse vocabulário é `400 invalid_request` nomeado: ignorar
em silêncio um campo que o cliente acha que editou mentiria.

Semântica por propriedade:

- `replace`: substitui todos os valores pelos declarados.
- `add`: em propriedade de lista (`category`, `photo`), anexa os
  valores que ainda não estão lá (a spec proíbe duplicar); em
  propriedade de valor único (`name`, `content`, `summary`,
  `published`, `visibility`), equivale a `replace` — não há a
  que anexar.
- `delete` com valores: remove os valores listados (os que não
  estão lá são ignorados). `delete` de propriedade inteira:
  aceito para `name`, `summary`, `content`, `category` e
  `photo`; para `published` e `visibility` é erro nomeado —
  post sem data ou sem visibilidade não é um estado que o
  modelo represente, e apagar a propriedade não pode inventar um.

A edição é montada sobre o estado atual do post: as propriedades
não citadas ficam como estão (inclusive anexos com metadados já
enriquecidos e o contexto de interação, que o Micropub não edita
nesta fatia). O resultado é um `EntryDraft` passado pelo mesmo
`apply_draft` da edição do painel; a validação é a do core, e
recusa dela é `400 invalid_request` com a mensagem do validador,
sem gravar nada. `published` substituído é aplicado sobre a
entrada (o `apply_draft` não toca a data; a criação a fixa antes
dele, a edição a troca depois). Tipo é re-derivado pela mesma
convenção da criação (foto se há anexos, article se há título,
note senão) — mas **slug e URL canônica são estáveis**, como na
edição do painel: editar não muda endereço, nem quando o tipo
muda. Por isso a resposta do update é sempre `204 No Content`:
a spec pede `201` com `Location` quando a URL muda, e aqui ela
nunca muda; sem URL nova e sem corpo, `204` é a resposta.

Efeitos: entrada viva dispara `publish_effects` com a mesma
regra do painel (Update AP se já era viva, Create se passa a
ser), com `updated_at` carimbado.

## Delete e undelete

`action=delete` é a exclusão do painel por outra porta: monta a
atividade `Delete` do ActivityPub com a entrada ainda viva,
aplica o soft delete do storage (`delete_entry`: `deleted_at`
carimbado, registro mantido como tombstone) e enfileira a
entrega. O post some da home, dos feeds e das listagens — as
leituras públicas filtram `deleted_at` — e o tombstone fica
para sindicações, reações e auditoria, como já era. Resposta
`204 No Content` (a spec aceita `200` ou `204`).

`action=undelete` é o espelho: nova primitiva do storage,
`restore_entry`, que limpa o `deleted_at` de um tombstone (o
`save_entry` não ressuscita — o upsert dele não toca
`deleted_at` — então restaurar precisava de ato explícito, como
excluir precisou). Restaurada uma entrada viva, os efeitos de
publicação saem como criação (`publish_effects` com Create): o
lado remoto recebeu um Delete, e a volta do post é um objeto
novo para ele. Resposta `204 No Content`.

Para enxergar o tombstone, o storage ganha a leitura de gestão
`entry_by_canonical_url_including_deleted`, que devolve a
entrada e o seu `deleted_at` (`None` se viva). As leituras
públicas seguem filtrando apagadas, sem mudança.

Erros nomeados, todos `400 invalid_request` e sem efeito:

- update ou delete de post já excluído: erro distinto de
  inexistente ("post excluído"), sugerindo o `undelete`;
- delete de post já excluído: idem;
- undelete de post que não está excluído: erro nomeado;
- qualquer ação sobre URL sem post: "post não encontrado".

## `q=source`

`GET /micropub?q=source&url=<URL canônica>` devolve a
representação Micropub do post, no formato que os clientes usam
para editar:

```json
{
  "type": ["h-entry"],
  "properties": {
    "name": ["..."],
    "content": ["..."],
    "summary": ["..."],
    "category": ["...", "..."],
    "published": ["..."],
    "photo": [{ "value": "<url>", "alt": "<alt>" }],
    "visibility": ["public"]
  }
}
```

Só entram propriedades presentes (sem `name` em note, sem
`photo` sem anexos de imagem). `photo` é texto puro quando a
imagem não tem alt e objeto `{"value", "alt"}` quando tem — o
mesmo formato que a criação aceita, para a volta
`q=source` → update ser simétrica. `visibility` entra sempre:
não é propriedade microformats padrão, mas é do vocabulário que
a criação desta casa aceita (#40), e omiti-la faria o cliente
que edita a partir do `q=source` perder a visibilidade do post.

Sem `url`, ou com URL sem post, é `400 invalid_request`
nomeado. **Decisão: `q=source` de post excluído é erro, não
representação** — `400 invalid_request` com descrição distinta
("post excluído"). O `q=source` é a vista de edição de um post
vivo; o tombstone é registro interno de exclusão, não um post
editável com outro nome, e devolvê-lo como representação
fingiria que ele ainda é um. Quem precisa agir sobre o
tombstone tem o `undelete`, que só pede a URL.

## Fora desta fatia

- Criar interações (reply/like/repost/bookmark) é o #43; update
  de interação de um post existente também não entra aqui.
- Editar `published` para o passado/futuro segue a data que o
  cliente declarar, sem validação de formato além da do modelo —
  a mesma postura da criação (#40).
