# Changelog

Todas as mudanças relevantes deste projeto serão registradas aqui, no formato
[Keep a Changelog](https://keepachangelog.com/pt-BR/1.1.0/), com versionamento
[SemVer](https://semver.org/lang/pt-BR/).

## [Unreleased]

### Adicionado

- `trama-identity password-reset` (#98, SPEC-023): redefine a
  senha da operadora **sem exigir a atual**, lendo a nova de
  `TRAMA_PASSWORD` (mínimo de 12 caracteres) — o caminho de
  recuperação quando a senha se perdeu. Vale com ou sem senha
  prévia, mira o tenant pelo mecanismo de sempre e registra o
  evento próprio `password_reset` na trilha de identidade
  (migração 13 libera o kind novo no CHECK da tabela).
- Backfeed: foto do autor e ator canônico (#100, SPEC-034).
  `autor.foto` opcional no `POST /backfeed` (o `u-photo` do
  h-card), validada como URL http(s); o ator é um objeto único
  por (silo, perfil) — nome e foto novos propagam pra todas as
  reações dele, e reenvio sem foto não apaga a que ele já tem.

- Backfeed fase 1: `POST /backfeed` (#77, SPEC-032, desenho
  do #73). O coletor externo empurra reações de silo já
  normalizadas com token de escopo novo `reactions:write`;
  o Trama não guarda credencial de silo. Like nasce público;
  comentário nasce **retido** e só renderiza depois que a
  operadora aprova na caixa de reações (ação nova Aprovar).
  Reenvio é idempotente pela chave (silo, id externo);
  edição guarda a versão anterior do conteúdo em
  `reaction_versions` (migração 11); remoção sinalizada é
  soft delete e reenvio restaura. Contrato em
  `docs/dev/backfeed.md`.
- Backfeed fase 1 (#77) concluído e mergeado em 2026-12-22.
- Micropub `q=source` sem URL lista as publicações (#87,
  SPEC-031): `GET /micropub?q=source` sem o parâmetro `url`
  devolve `{"items": [...]}` com as entradas vivas do tenant,
  mais recentes primeiro, cada uma no formato do `q=source`
  unitário mais a propriedade `url` — é como clientes
  Micropub descobrem os posts antigos pra editar (editar já
  existia desde o #42). Aceita `limit` (padrão 20, teto 100)
  e `offset`; apagadas ficam fora e o escopo exigido segue
  `post:write`. Antes, a consulta sem URL devolvia erro
  `invalid_request`.
- Micropub `q=source` sem URL (#87) concluído e mergeado em
  2026-12-22.
- Folha de estilo padrão mínima nas páginas IndieWeb (#86,
  SPEC-029): toda página emitida pelo shell do adapter (home e
  página de entrada, em todos os tenants) carrega um bloco
  `<style>` embutido com a folha padrão — fonte do sistema,
  largura máxima de leitura de 42rem centrada, `line-height`
  confortável, imagens responsivas, sindicação discreta e
  esquema escuro por `prefers-color-scheme`. Sem nenhum
  recurso externo. Antes, as páginas saíam em HTML cru, sem
  CSS algum.
- Folha de estilo padrão mínima (#86) concluída e mergeada
  em 2026-12-21.
- Verificação de código IndieAuth no authorization endpoint
  (#60, SPEC-024): o `POST /auth/authorize` ganha o segundo
  formato — corpo com `code` e sem `decision` é a **verificação
  de código** do fluxo de autenticação, que clientes sem escopos
  (webmention.rocks, IndieLogin) fazem ao próprio authorization
  endpoint. A verificação reusa a primitiva de resgate do token
  endpoint (consumo único, expiração, vínculo e PKCE, um erro só
  sem distinguir o motivo) e responde JSON só com `me`, com
  `Cache-Control: no-store` — nenhum access token nasce neste
  caminho, mesmo com escopos no código. Erros no mesmo formato
  OAuth do token endpoint (`invalid_request`, `invalid_grant`,
  `unsupported_grant_type`). O POST da decisão da operadora
  segue intacto; os dois formatos se distinguem pelos campos
  presentes. Achado da prova viva do #31: sem esta perna, o
  login de identidade no webmention.rocks morria no retorno do
  consentimento.
- Verificação de código IndieAuth no authorization endpoint
  aprovada e mergeada em 2026-12-16 (PR #62).

- Criar e operar tenants pela CLI de identidade (#54,
  SPEC-023; quarta fatia do ADR-007): a CLI `trama-identity`
  ganha o comando `tenant-create <domínio>`, que materializa a
  pasta do tenant no layout da SPEC-020 (`tenant.toml` com a
  trava de domínio, banco migrado, `media/`, `secrets/` 0700)
  e roda o **setup de identidade existente** dentro dela —
  chaves, perfil com a base derivada do domínio e senha
  inicial pelo fluxo seguro de sempre. Os comandos existentes
  (setup, rotate-key, password-change, token-*) passam a
  mirar o tenant escolhido por `TRAMA_TENANT`/`--tenant`
  quando `TRAMA_TENANTS_DIR` está configurada, com os erros
  nomeados de sempre (tenant inexistente listando os
  disponíveis, seleção ambígua, raiz combinada com
  `TRAMA_DB`/`TRAMA_SECRETS_DIR`); sem raiz, a CLI é a
  histórica. O OPERACAO documenta o caminho de adoção do
  layout pela instância de um domínio só — mover os arquivos
  para `tenants/<domínio>/`, sem converter nada.
- CLI de tenants aprovada com a pilha do condomínio
  em 2026-12-15.
- Laços de fundo iterando os tenants (#53, SPEC-022; terceira
  fatia do ADR-007): no modo condomínio, o laço periódico das
  filas (webmention de entrada e saída, entrega ActivityPub)
  itera **todos** os tenants da raiz, um de cada vez, reusando os
  processadores e as filas que já vivem no banco de cada um —
  nenhuma fila nova, nenhum escalonador. A passagem de cada
  tenant abre com a consulta de saúde da própria fila
  (`queue_counts`, a mesma da página de saúde do painel): fila
  quebrada vira falha registrada com o domínio, impressa pelo
  laço, sem impedir a passagem dos demais no mesmo ciclo.
  `TRAMA_TENANT` deixa de escolher o tenant do laço e passa a
  nomear só os comandos de uma vez (nome explícito segue
  validado na partida); sem raiz de tenants, o laço de um tenant
  só é o histórico, intocado.
- Laços de fundo multi-tenant aprovados com a pilha do
  condomínio em 2026-12-15.
- Resolução de tenant pelo domínio (#52, SPEC-021; segunda fatia
  do ADR-007): com a raiz de tenants configurada, o processo serve
  todos os domínios de uma vez e um middleware resolve cada
  requisição pelo `Host` — painel, IndieAuth, Micropub,
  Webmention, ActivityPub e mídia operam com o banco, os
  segredos, as sessões e os tokens do tenant resolvido, e tudo
  que deriva de base URL (canônicas, issuer, actor, WebFinger,
  feeds, `Location` do Micropub) deriva dele. Domínio fora da
  raiz é 404 nomeado, sem tenant padrão; `/healthz` é do processo
  e responde com qualquer `Host`. Sem raiz, o comportamento é o
  histórico (um tenant só, `Host` ignorado). `TRAMA_TENANT` passa
  a nomear o tenant dos comandos de uma vez e do laço periódico;
  a iteração do laço por todos os tenants é o #53.
- Resolução de tenant pelo domínio aprovada com a pilha do
  condomínio em 2026-12-15.
- Layout de tenants (#51, SPEC-020; primeira fatia do ADR-007):
  raiz configurável por `TRAMA_TENANTS_DIR`/`--tenants-dir`, com
  uma pasta por domínio (`tenant.toml`, `trama.db`, `media/`,
  `secrets/`), descoberta e validação de todos os tenants na
  partida com erro nomeado (fail-fast), e o `Tenant` como
  endereço dos componentes do domínio (store, mídia, segredos).
  O processo segue servindo um tenant só — o do layout, escolhido
  por `TRAMA_TENANT`/`--tenant` ou por ser o único — e o modo
  atual de um domínio só segue intacto sem a raiz. Resolução por
  Host é o #52; laços multi-tenant, o #53; CLI de tenants, o #54.
- Layout de tenants aprovado com a pilha do condomínio
  em 2026-12-15.
- ADR-007 (#50): multiusuário por domínio — um processo serve N
  domínios, com um banco SQLite e uma pasta por tenant (espírito
  maildir, unidade portável), resolução de tenant pelo Host,
  implantação padrão em condomínio e fronteira anti-overengineering
  (sem filas novas). Desdobramento nos tickets #51 a #54.
- IndieAuth — descoberta e metadata (#28, SPEC-012): a home anuncia
  `authorization_endpoint` (`/auth/authorize`) e `token_endpoint`
  (`/auth/token`) no `Link` header e nas tags `<link>`, e
  `/.well-known/oauth-authorization-server` serve a metadata
  RFC 8414 (issuer da instância, `response_types_supported: ["code"]`,
  PKCE S256, escopos do ADR-005). Os fluxos dos endpoints são os
  tickets #29 e #30.
- Descoberta e metadata IndieAuth aprovadas com a pilha IndieAuth
  em 2026-12-15.
- IndieAuth — endpoint de autorização (#29, SPEC-013; PR empilhado
  sobre o #28): `GET`/`POST /auth/authorize` com o login do cliente
  web reaproveitado (o login ganha `next` restrito a este fluxo),
  tela de consentimento com nome descoberto do cliente, PKCE S256
  obrigatório, `redirect_uri` validado contra os redirects que o
  cliente declara na própria página (busca pelo fetch guardado
  anti-SSRF) e código de autorização de uso único e vida de
  10 minutos, gravado só como hash (migração 8). A primitiva de
  resgate (`trama_identity::redeem_auth_code`: consome na primeira
  tentativa, confere expiração, vínculo e PKCE) nasce pronta para o
  token endpoint do #30.
- Endpoint de autorização IndieAuth aprovado com a pilha IndieAuth
  em 2026-12-15.
- IndieAuth — token endpoint e verificação (#30, SPEC-014; PR
  empilhado sobre o #29): `POST /auth/token` troca o código de
  autorização por access token, conferindo PKCE, cliente, redirect
  e validade pela primitiva de resgate do #29 (tentativa errada
  queima o código; erros no formato OAuth, sem detalhe interno).
  Com escopos, a resposta traz `me`, `access_token`, `token_type`
  e `scope`; sem escopo (fluxo de identidade, o do IndieLogin),
  só o `me` e nenhum token nasce. O access token mora no mesmo
  cofre dos tokens de API, marcado com origem `indieauth` e o
  `client_id` (migração 9: colunas `origin` e `client_id` em
  `api_tokens`), e a revogação é a mesma via da CLI — que passa a
  mostrar a origem na listagem. `GET /auth/token` é o endpoint de
  verificação para servidores de recurso: Bearer válido devolve
  `me`, `client_id` e `scope` (token de API verifica igual, com
  `client_id` nulo); inválido ou revogado é 401.
- Token endpoint IndieAuth aprovado com a pilha IndieAuth
  em 2026-12-15.
- IndieAuth — Bearer nas rotas de API (#31, SPEC-015; PR empilhado
  sobre o #30; só a parte de código — a prova viva no IndieLogin e
  nos Receiver Tests do webmention.rocks espera o deploy e segue
  aberta no ticket): a conferência de Bearer e de escopo por
  operação vira a régua compartilhada `api_auth` do servidor —
  token ausente, malformado, desconhecido ou revogado é
  `401 invalid_token`; token válido sem o escopo da operação é
  `403 insufficient_scope` (RFC 6750), para as duas origens, no
  mesmo cofre. A verificação do #30 passa a autenticar pela régua,
  sem mudar de comportamento, e os literais dos escopos canônicos
  ganham fonte única nas constantes dela. Rota de API com operação
  ainda não existe — criar post, enviar mídia e ler reações seguem
  só do painel — então a régua nasce provada por testes de
  integração sobre rotas-sonda, pronta para a primeira rota de API
  (registro do que ficou sem superfície na SPEC-015).
  `docs/OPERACAO.md` ganha a seção de IndieAuth: como um cliente
  se autentica, os escopos, a revogação pela CLI e a prova viva
  pendente.
- Micropub — endpoint, descoberta e criação de note/article (#40,
  SPEC-016): a primeira rota de API com operação do Trama. A home
  anuncia `rel="micropub"` no `Link` header combinado e na tag
  `<link>`, com o caminho (`/micropub`) na fonte única do adapter.
  `POST /micropub` cria note e article por form-encoded
  (`h=entry`, `name`, `content`, `category[]`) e por JSON
  (`h-entry` com `properties`), atrás da régua `api_auth` com
  escopo `post:write` (sem token 401, sem escopo 403), respondendo
  `201` com `Location` da URL canônica e erros no formato
  Micropub/OAuth. `GET /micropub?q=config` responde a configuração
  ainda sem `media-endpoint` (ele é do #41); consulta sem suporte
  é erro nomeado. A criação passa pelo miolo extraído do
  compositor do painel (`compose::create_entry` sobre
  `EntryDraft`): mesma validação do core, mesma persistência e
  mesma fila de sindicação/federação para as duas portas — o
  painel passa a criar pelo mesmo caminho, sem mudar de
  comportamento.
- Endpoint Micropub, descoberta e criação aprovados com a pilha
  Micropub em 2026-12-15.
- Micropub — endpoint de mídia e posts com foto (#41, SPEC-017;
  PR empilhado sobre o #40): `POST /micropub/media` recebe o
  arquivo no campo `file`, atrás da régua `api_auth` com escopo
  `media:upload` (sem token 401, sem escopo 403), e grava pelo
  mesmo pipeline da `trama-media` do upload do painel (tipo da
  assinatura, imagem re-encodada sem EXIF, nome por hash),
  respondendo `201` com `Location` da URL pública da mídia;
  recusa do pipeline (SVG, tipo não suportado, acima do teto)
  volta `400 invalid_request` com a mensagem legível dele. O
  caminho (`/micropub/media`) nasce na mesma fonte única do
  adapter. `GET /micropub?q=config` anuncia o `media-endpoint`
  só quando a instância tem mídia local configurada e perfil —
  e a lista de tipos ganha `photo`. Na criação, `photo` (form:
  `photo`/`photo[]` + `photo_alt`; JSON: URL ou objeto
  `{value, alt}`) faz a entrada `photo` pelo mesmo
  `compose::create_entry` das fotos do painel, com o alt por
  imagem barrado pelo validador do core quando falta (`400`,
  nada criado).
- Endpoint de mídia Micropub e posts com foto aprovados com a
  pilha Micropub em 2026-12-15.
- Micropub — update, delete/undelete e `q=source` (#42, SPEC-018;
  PR empilhado sobre o #41): o `POST /micropub` despacha por
  `action` — `update` (replace/add/delete de `name`, `content`,
  `summary`, `category`, `published`, `visibility` e `photo`, em
  form-encoded e JSON), `delete` e `undelete`, tudo atrás da
  régua `api_auth` com escopo `post:write`. Editar cai no mesmo
  caminho da edição do painel (`apply_draft`, validação do core,
  `publish_effects`), com slug e URL canônica estáveis — por
  isso o update responde sempre `204`. Excluir cai no caminho
  compartilhado extraído para o `compose` (`soft_delete_entry`:
  Delete AP com a entrada viva, soft delete, entrega
  enfileirada), que o painel passa a chamar também. Restaurar
  ganha primitiva própria no storage (`restore_entry`, espelho
  do soft delete) e a leitura de gestão
  `entry_by_canonical_url_including_deleted`, que enxerga o
  tombstone para distinguir viva, excluída e inexistente — cada
  estado com seu erro nomeado, sem efeito colateral.
  `GET /micropub?q=source&url=...` devolve a representação
  Micropub do post vivo (`h-entry` com as propriedades
  presentes, `photo` em texto ou `{value, alt}`, `visibility`
  sempre), exigindo `post:write` como as ações; post excluído é
  erro nomeado, não representação — o tombstone é registro
  interno, e quem age sobre ele tem o `undelete`.
- Update, delete/undelete e `q=source` do Micropub aprovados com
  a pilha Micropub em 2026-12-15.
- Micropub — reações próprias (#43, SPEC-019; PR empilhado sobre
  o #42): o `POST /micropub` cria reply, like, repost e bookmark
  a partir de `in-reply-to`, `like-of`, `repost-of` e
  `bookmark-of` (form-encoded repetível e JSON), atrás da régua
  `api_auth` com `post:write`. A propriedade de interação manda
  no tipo e os alvos vão para o `InteractionContext` do
  `EntryDraft` — a criação é a do miolo compartilhado
  (`compose::create_entry`), com a validação do core (reply
  exige alvo e corpo; like/repost/bookmark, só o alvo), URL
  canônica na coleção do tipo (`/replies`, `/likes`, `/reposts`,
  `/bookmarks`) e os efeitos do painel: webmention de saída para
  cada alvo, Create/Like/Announce ActivityPub enfileirados para
  as seguidoras — e bookmark sem federação, como o adapter já
  decidia. Duas famílias de interação no mesmo pedido são
  conflito `400 invalid_request` sem criar nada. O `q=config`
  anuncia os quatro tipos em `post-types`.
- Reações próprias via Micropub aprovadas com a pilha Micropub
  em 2026-12-15.

### Alterado

- A esteira de CI migra da Gambi pro GitHub Actions (#81, molde
  mocambo#99): `.github/workflows/ci.yml` é o único workflow (checks
  como portão de merge; publish da imagem pro GHCR condicionado à
  variável `IMAGE_PUBLISH`) e `.forgejo/workflows/` foi removido.
  Contrato em `docs/dev/ci-github.md`. A auditoria de conformidade
  roda em modo relatório até a norma conhecer a rota do GitHub
  (gosplan#32) e as não conformidades pré-existentes serem sanadas.
- O modelo universal de mensagens (UniversalEntry/UniversalReaction,
  validador e erros) sai do `trama-core` e passa a vir do crate
  **Tekó** (#71, SPEC-026), consumido com pin exato
  (`teko = "=0.1.0-dev.1"`, registro da Gambi): o `trama-core` é
  agora uma casca fina que re-exporta o modelo e guarda só o que é
  do servidor — `ports`, `SyndicationRecord`/`SyndicationStatus`
  (contabilidade do pipeline, D2) e a lista `RESERVED_SLUGS`,
  que passa a ser fornecida como parâmetro ao validador (D3).
  A entrada troca o campo `syndications` por `syndicated` (as URLs
  públicas das cópias, derivadas dos registros Published na
  leitura do storage) e ganha `author` e `content_warning` como
  campos do modelo. Comportamento observável do servidor
  inalterado; payloads antigos com `syndications` embutido
  continuam legíveis.
- Consumo do Tekó pelo Trama aprovado e mergeado em 2026-12-20
  (PR #72).

### Corrigido

- Rótulo dos links de sindicação IndieWeb (#85, SPEC-030):
  cópias declaradas via Micropub nascem com protocolo
  `indie_web` e renderizavam todas com o rótulo "IndieWeb"
  ("Publicado também em: IndieWeb, IndieWeb e IndieWeb"). O
  rótulo agora deriva do host da URL da cópia —
  `instagram.com` vira Instagram, `threads.com`/`threads.net`
  viram Threads, `facebook.com` vira Facebook, e host
  desconhecido rotula pelo próprio host. Demais protocolos
  seguem rotulados pelo protocolo.
- Rótulo de sindicação pelo host (#85) concluído e mergeado
  em 2026-12-22.
- Endereço canônico (slug) das entradas (#80, SPEC-009): a
  derivação engolia texto além da primeira frase/linha (varria a
  semente inteira até o teto de 80 caracteres) e transformava
  letra acentuada em separador, mutilando palavras em português
  («não» virava `n-o`, «validação» virava `valida-o`). Agora o
  slug corta no primeiro `.` ou no primeiro enter e translitera
  por decomposição Unicode (NFD) sem marcas combinantes — «Eu não
  resisto a nós dois. Nunca resisti.» vira
  `eu-nao-resisto-a-nos-dois`. Endereços já publicados não mudam;
  a regra vale pra derivação nova.
- Micropub descartava a `syndication` (#76, SPEC-028): o create
  com `properties.syndication` devolvia `201` e criava a entrada,
  mas a propriedade sumia — nem o `q=source` a devolvia, nem a
  página renderizava os `u-syndication`. A escrita agora é
  completa: o create (JSON e form) lê a propriedade e grava um
  registro `indie_web` por URL declarada; URL não absoluta é
  erro nomeado do validador, nunca descarte silencioso. O update
  ganha a propriedade no vocabulário editável — `add`/`replace`/
  `delete` governam o conjunto declarado, sem tocar nos
  registros de pipeline — e o `q=source` emite a lista derivada.
  No storage, a migração 10 alarga a chave de `syndications`
  para `(entry_id, protocol, external_id)`: várias cópias do
  mesmo protocolo por entrada, como as cópias declaradas e os
  chunks da SPEC-006 pedem. Testes novos submetem o create como
  um cliente real e conferem `q=source` e HTML renderizado.
- Escrita da `syndication` pelo Micropub aprovada e mergeada em
  2026-12-21 (PR #78).
- Consentimento IndieAuth sem escopos (#74, SPEC-027): as caixas
  de escopo da página de consentimento eram renderizadas **fora**
  do `<form>` de decisão, então o navegador nunca as enviava no
  submit — o código de autorização nascia sem escopos e o token
  endpoint respondia só `{"me": ...}`, sem `access_token`, mesmo
  com a operadora aprovando tudo. O bloco de escopos agora vive
  dentro do formulário, com a página visualmente idêntica. Teste
  novo submete o formulário como renderizado (só os campos que um
  navegador enviaria a partir do `<form>`) e exige os escopos no
  resgate do código; a suíte antiga montava o corpo à mão e não
  pegava o defeito.
- Correção do consentimento IndieAuth aprovada e mergeada em
  2026-12-20 (PR #75).

### Corrigido

- Repost de post sindicado e create Micropub atômico (#92,
  SPEC-033): gravar `syndication` numa entrada cujas URLs já
  tinham sido declaradas por uma entrada apagada devolvia 500 —
  o soft delete não liberava as cópias declaradas e a UNIQUE
  `(protocol, external_id)` seguia ocupada pelo tombstone. O
  `delete_entry` agora remove as linhas `indie_web` da entrada
  na mesma transação do carimbo (registros de pipeline ficam),
  e a **migração 12** libera as cópias dos tombstones que já
  existiam. E o create com `syndication` virou atômico de
  verdade: entrada e registros gravam numa transação só, pela
  porta combinada `save_entry_with_syndications` — falha no
  meio não deixa mais a entrada no ar pela metade.
- Correção do repost sindicado e do create atômico (#92)
  concluída e mergeada em 2026-12-22.

## [0.1.0] — 2026-12-13

Primeira fatia completa (meta #2): IndieWeb + ActivityPub publicando de
verdade, provados entre duas instâncias Trama reais rodando localmente
(`docs/LAUDO-0.1.0.md`). A tag `v0.1.0` sai do merge final aprovado —
procedimento registrado no laudo. Guia de operação em
`docs/OPERACAO.md`.

### Adicionado

- Release 0.1.0 (#14; PR empilhado sobre o #25): prova de ponta a
  ponta executável entre duas instâncias Trama
  (`tests/release_e2e.rs`) — post pelo compositor, Follow/Accept
  assinados, Like via ActivityPub e resposta via webmention agregados
  na mesma caixa, página canônica exibindo as reações. Correção achada
  pela prova: "própria casa" no webmention agora compara a autoridade
  (host + porta efetiva), não só o host — menção entre instâncias no
  mesmo host em portas diferentes não é mais engolida como auto-eco.
- Moderação operável (#13, SPEC-011; PR empilhado sobre o #24):
  página `/admin/moderation` com bloquear/desbloquear ator e domínio
  (bloqueio tombstoneia retroativamente as reações do alvo, encerra
  seguidora de ator e cancela as entregas pendentes do domínio),
  silenciar domínio (some da caixa unificada sem rejeitar, apagar ou
  tocar em entrega; reversível), remover reação com motivo, aprovar e
  rejeitar seguidora pendente com `Accept`/`Reject` enfileirados sobre
  o `Follow` original guardado, e diário de moderação consultável.
  Visibilidade `followers` nova no modelo: federa só para seguidoras
  e não aparece no site. Migrações 6 e 7 no storage.
- Mídia local (#12, SPEC-010; PR empilhado sobre o #23): crate
  `trama-media` com nome de arquivo por SHA-256 do conteúdo gravado
  (dedup natural), tipo detectado da assinatura (JPEG/PNG/WebP/GIF,
  MP3/Ogg/WAV/FLAC/M4A, MP4/WebM; SVG recusado), tetos por tipo
  (20/64/256 MiB), imagem re-encodada em Rust puro com orientação do
  EXIF aplicada e metadados removidos (principal ≤1600 px, miniatura
  320 px, GIF animado preservado), áudio/vídeo guardados sem
  transcodificar e sem GC de órfãs nesta fatia. Servidor serve
  `GET /media/{arquivo}` com cache imutável e recebe upload pelo
  compositor (`POST /admin/media/upload`, multipart, sessão+CSRF) e
  pela CLI `--upload-media`; anexo local ganha hash, dimensões e mime
  reais no `MediaAttachment`.
- Cliente web base da operadora (#11, SPEC-009; PR empilhado sobre o #22):
  login com senha Argon2id e sessão HMAC em cookie (CSRF derivado da
  sessão, rate limit de login), compositor dos 7 tipos com rascunho como
  `private` + `extensions.draft`, publicação enfileirando webmention e
  entrega ActivityPub, edição com `Update`, exclusão com confirmação,
  tombstone e `Delete` AP, caixa unificada geral e por entrada com
  resposta só pela rede de origem (`enqueue_reply` do #10) e página de
  saúde da federação com retry manual. Storage ganhou consultas de
  leitura da fila/reações/auditoria e `retry_queue_item`; a identidade
  ganhou token CSRF derivado da sessão.

- Documentação importada do Google Drive: ADR-001 a ADR-005 e SPEC-000 a SPEC-007.
- ADR-006 com as decisões de escopo de 2026-12-13: IndieWeb e ActivityPub em
  primeira classe, Cloudflare abandonada, banco próprio como fonte da verdade,
  moderação desde a saída.
- Anatomia GOST perfil Lilya em `.gost/`, licença GPLv3 e repo público.
- Tickets da primeira fatia abertos na forja (meta #2, subtickets #3 a #14).
- Workspace Cargo e crate `trama-core` (#3): modelo `UniversalEntry`/
  `UniversalReaction`, `EntryValidator` dos sete tipos da fatia e traits de
  fronteira, com testes. Sem tokio/sqlx, sem renderização de Markdown.
- `trama-core`: modelo canônico, validador dos sete tipos da primeira fatia e
  traits de fronteira, com 13 testes (#3, PR #15).
- `trama-storage-sqlite`: schema revisado (entries com payload canônico e
  soft delete, syndications com resolução reversa, reactions com tombstone,
  federation_queue com claim por lease, ap_followers, api_tokens, blocklist,
  actor_profile), migrações versionadas e repositórios do core sobre rusqlite
  (#4).
- `trama-storage-sqlite`: schema revisado, repositórios, fila com lease e
  tombstone de reações, com 25 testes no workspace (#4, PR #16).
- `trama-identity`: setup idempotente com chaves ActivityPub novas
  (RSA-2048, segredo `0600` fora do banco), rotação com arquivo da chave
  antiga e diário de identidade, senha Argon2id, tokens de API com escopo
  (só hash no banco), primitiva de sessão HMAC e CLI mínima de bootstrap
  (#5). Migração 2 do storage: `ap_key_id`/`ap_key_algorithm`,
  `operator_auth`, `identity_events`.
- `trama-identity`: setup com chaves RSA-2048 novas, segredos fora do banco,
  senha Argon2id, tokens com escopo e CLI de bootstrap (#5, PR #17).
- `trama-adapter-indieweb`: página canônica mf2 (h-card com `rel="me"`,
  h-entry dos sete tipos, reações como `u-comment h-cite` com contadores),
  feeds Atom e JSON Feed, Markdown renderizado pelo Joaju embutido atrás da
  fronteira `MarkdownRenderer` com sanitização por allowlist (#6).
- `trama-server`: face pública servindo de verdade — `/`, `/{colecao}/{slug}`,
  `/feed.xml`, `/feed.json`, `/healthz` — sobre o banco próprio, com 404
  limpo para slug inexistente ou privado (#6).
- `trama-adapter-indieweb` + `trama-server`: página canônica mf2, h-card,
  feeds Atom/JSON e servidor público mínimo, Markdown pelo Joaju embutido
  (#6, PR #18).
- Webmention entrada e saída (#7): `POST /webmention` com 202 e estado
  consultável, verificação assíncrona na fila de federação, parse mf2 com
  post type discovery no adapter (reply/like/repost/bookmark/rsvp/menção),
  tombstone em menção removida, blocklist e anti-eco aplicados, descoberta
  de endpoint (Link header, depois HTML) e envio com retry/backoff.
  Anti-SSRF com conexão pinada no IP validado: todos os IPs do DNS
  validados, redirect revalidado salto a salto, proxy de ambiente
  desligado, teto de 512 KB em streaming. `ReactionType` ganha `mention` e
  `rsvp` (migração 3 do storage recria `reactions` preservando tombstones).
- Webmention entrada e saída com verificação anti-SSRF, tombstone em remoção
  e tipos de reação `mention`/`rsvp` (#7, PR #19).
- `trama-adapter-activitypub` + rotas no `trama-server`: WebFinger, actor
  Person com `publicKey` da identidade, outbox paginada (public+unlisted),
  coleções de seguidoras/seguindo só com contagem, NodeInfo 2.1/2.0 e
  content negotiation na URL canônica (JSON-LD para o Fediverso, HTML mf2
  para navegador). Objetos Note/Article/Image, atividades
  Create/Update/Delete/Like/Announce na forma final para a entrega (#9);
  `bookmark` e `private` não federam (#8).
- `trama-adapter-activitypub`: WebFinger, actor, outbox paginada, objetos
  Note/Article/Image e NodeInfo; bookmark não federa e seguidoras só com
  contagem (#8, PR #20).
- ActivityPub entrada e entrega (#9): `POST /ap/inbox` e `/ap/shared-inbox`
  com verificação obrigatória de HTTP Signature draft-cavage `rsa-sha256`
  (digest do corpo exato, `date` em ±5 min, `keyId` do próprio ator),
  blocklist antes de rede, cache de atores remotos de 24h com uma rebusca
  em falha (rotação de chave) e fetch assinado em modo seguro. Follow vira
  seguidora aceita com `Accept` enfileirado, Undo desfaz, Create/Update/
  Like/Announce/Delete viram `UniversalReaction` com dedup e tombstone,
  Block remoto vira blocklist do ator; idempotência por id da atividade
  (migração 4: `ap_remote_actors`, `ap_processed_activities`,
  `federation_queue.entry_id` anulável). Entrega assinada pela
  `federation_queue` com sharedInbox preferencial e dedup, retry com
  backoff até 5 tentativas, 4xx/3xx definitivos morrem sem retry; sem
  chave carregada nada sai anônimo. Adapter ganha as peças puras de
  assinatura (montar/verificar string e digest, verificar RSA) e de
  entrada (actor remoto, WebFinger, Accept). Correção pega pela fixture:
  `Host` assinado inclui a porta não padrão, como o cliente HTTP manda.
- ActivityPub entrada e entrega: inbox com assinatura HTTP verificada,
  seguidores, Accept assinado e entrega com retry pela fila (#9, PR #21).
- Pipeline único de reações (#10, SPEC-008): crate `trama-reactions` com
  o `ReactionIngestor` do ADR-004 — blocklist, resolução de alvo (URL
  canônica, sindicação, CID, reação pai), anti-eco, dedup com tombstone
  e sanitização, nesta ordem e com cada decisão no diário de auditoria
  `reaction_ingest_log` (migração 5). Webmention e inbox AP migrados
  para o pipeline sem mudar o comportamento observável; Delete/Undo
  viram tombstone pela porta única. Caixa unificada de reações (lista
  ordenada, contadores por tipo e por protocolo, filtro por protocolo,
  tombstone visível quando pedido) consumida pela página canônica.
  Reply routing: resposta sai só pela rede de origem da reação
  (webmention para `indie_web`, entrega AP para a inbox pessoal do ator
  para `activity_pub`, nenhum canal para protocolo sem adapter), um
  item só na fila, nunca cruzando rede. Polling/backfill fora da fatia.
- Pipeline único de reações, caixa unificada e reply routing aprovados no resumo final da fatia.
- Cliente web base aprovado no resumo final da fatia.
- Mídia local aprovada no resumo final da fatia.
- SPEC-011: moderação operável — semânticas de bloquear/silenciar,
  visibilidade `followers`, diário de moderação e seguidora pendente (#13).
- Moderação operável aprovada no resumo final da fatia.
- Release 0.1.0 aprovada no resumo final da fatia.
