# SPEC-017: Micropub — endpoint de mídia e posts com foto

Ticket #41, segunda fatia do plano Micropub (#40 criação →
**#41 endpoint de mídia** → #42 update/delete/`q=source` → #43
reações). A fatia anterior deixou o endpoint de criação sobre o
miolo compartilhado (`compose::create_entry`) e a régua `api_auth`
(SPEC-015), e deixou `q=config` deliberadamente sem
`media-endpoint`: anunciar um endpoint que não existe mentiria
para o cliente. Esta fatia cria o endpoint — e a régua para
anunciá-lo é a mesma: ele só aparece quando pode ser usado.

A regra da fatia anterior vale de novo: **o Micropub é outra porta
para o mesmo miolo, nunca um caminho paralelo**. Upload pelo
endpoint de mídia e upload pelo compositor do painel caem no
mesmo pipeline da `trama-media` (SPEC-010); foto criada pelo
Micropub e foto criada pelo painel caem no mesmo
`compose::create_entry`, com a mesma validação do core.

## O endpoint de mídia (`POST /micropub/media`)

O caminho é constante do adapter IndieWeb, ao lado do endpoint
Micropub: `MICROPUB_MEDIA_ENDPOINT_PATH` = `/micropub/media`,
com `micropub_media_url(base)` — a mesma fonte única de onde
saem o anúncio no `q=config` e a rota do servidor.

Autenticação e escopo: a régua da SPEC-015 roda antes de qualquer
campo do multipart ser lido — `authorize_api(state, headers,
SCOPE_MEDIA_UPLOAD)`. Sem token válido, `401 invalid_token`;
token sem `media:upload`, `403 insufficient_scope`. Vale token
de qualquer origem (`api` ou `indieauth`), como em toda a API.

O corpo é `multipart/form-data` com o arquivo no campo `file` —
o campo que a spec Micropub define para o media endpoint. Outros
campos são ignorados (o alt NÃO mora no upload: ele é declarado
na criação do post, como no painel, onde o upload só pré-preenche
o formulário). O arquivo passa pelo `MediaStore::store` da
`trama-media`, sem desvio:

- tipo detectado da assinatura do conteúdo, nunca do nome nem do
  `Content-Type` declarado;
- imagem decodificada, orientação do EXIF aplicada e re-encodada
  sem metadados, variantes de 1600px e 320px, nome pelo SHA-256
  dos bytes gravados (dedup natural);
- SVG recusado pelo nome, como em todo o pipeline.

Sucesso: `201 Created` com `Location` = URL pública absoluta da
mídia (`{base}/media/<arquivo>`), a mesma que o caminho existente
`GET /media/{arquivo}` serve — é a resposta que a spec Micropub
define para o media endpoint, e é essa URL que o cliente
referencia depois no `photo` da criação.

Erros, sempre JSON no formato Micropub/OAuth
(`{"error", "error_description"}`), sem vazar interno:

- sem campo `file`, ou campo vazio: `400 invalid_request`;
- recusa do pipeline (arquivo vazio, SVG, tipo não suportado,
  imagem inválida, acima do teto do tipo): `400 invalid_request`
  com a mensagem do pipeline — ela é legível, é a mesma que o
  painel mostra à operadora, e não expõe nada interno;
- falha de E/S ao gravar: `500 server_error`, descrição sóbria;
- instância sem diretório de mídia configurado, ou sem perfil de
  operadora: `503 server_error` — erro fechado, como o upload do
  painel responde quando a mídia está desligada.

Limite de corpo da rota: o teto HTTP é o maior teto do pipeline
(vídeo, 256 MiB) mais folga de enquadramento multipart. Quem
recusa por tipo e tamanho, com erro nomeado, é o pipeline — um
teto HTTP menor cortaria arquivo legal com erro opaco antes de o
pipeline poder nomeá-lo.

## `q=config` anuncia o `media-endpoint`

`GET /micropub?q=config` passa a incluir
`"media-endpoint": "{base}/micropub/media"` — **só quando a
instância tem mídia local configurada e perfil de operadora**.
Sem diretório de mídia, o endpoint responderia 503 a qualquer
upload; anunciá-lo seria a mentira que o #40 se recusou a contar.
Os testes do #40 (config sem mídia → sem `media-endpoint`)
seguem valendo sem edição.

A lista `post-types` ganha o tipo `photo` (propriedades:
`photo`, `content`, `category`, `published`, `visibility`),
agora que ele pode ser criado por esta porta.

## Criação de foto (`POST /micropub`)

`photo` presente no pedido faz a entrada ser do tipo `photo` —
a foto é o que define o tipo, como o `name` define o article na
fatia anterior. Título (`name`), corpo, categorias, data e
visibilidade funcionam como já funcionavam.

- **Form-encoded**: `photo` (ou `photo[]` repetido) com a URL da
  mídia — normalmente a devolvida pelo endpoint de mídia — e
  `photo_alt` com o texto alternativo, um por foto, na mesma
  ordem.
- **JSON**: `properties.photo` com a URL em texto puro (sem alt)
  ou o objeto da spec Micropub, `{"value": "<url>", "alt":
  "<texto>"}` — `value` é a URL, `alt` é o texto alternativo.

Cada foto vira um `MediaAttachment` de imagem no `EntryDraft`,
montado como o painel monta o dele (URL, mime chutado pela
extensão, alt declarado); o `create_entry` enriquece os metadados
reais quando a URL é mídia local, pelo caminho que já existe.
URL externa é aceita como o painel aceita — quem valida é o core.

O alt é obrigatório em toda imagem, e quem barra é o validador
do core (`attachments.alt_text`), não uma checagem nova da borda:
foto sem alt volta `400 invalid_request` com a mensagem do
validador, e nada é criado — a criação compartilhada valida
antes de persistir.

## Fora desta fatia

- Update, delete e `q=source`: #42.
- Criar reply/like/repost/bookmark pelo Micropub: #43.
- Upload embutido na criação (arquivo direto no `POST
  /micropub`, sem passar pelo media endpoint): a spec permite
  clientes que mandam a URL; o fluxo de duas etapas (upload →
  referencia) é o que o painel já faz e o que esta fatia serve.
- Áudio/vídeo pelo Micropub: o pipeline aceita e o endpoint
  grava, mas post que os referencie não é tipo desta fatia —
  como no painel, onde eles também não têm campo no compositor.

## Aceite (o do ticket, em testes de integração)

- Upload multipart com token `media:upload` devolve `201` com
  `Location`, e um GET nessa URL responde a mídia processada
  pelo caminho existente.
- Upload sem o escopo: `403`; sem token: `401`. Arquivo recusado
  pelo pipeline (SVG): erro nomeado, nada gravado.
- Foto criada por Micropub (form e JSON) com a mídia e o alt
  aparece na página canônica igual à do painel; foto sem alt:
  `400` e nada é criado.
- `q=config` com mídia configurada anuncia `media-endpoint`
  apontando para o endpoint real.
