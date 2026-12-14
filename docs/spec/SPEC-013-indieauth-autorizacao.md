# SPEC-013: IndieAuth — endpoint de autorização com PKCE e consentimento

Ticket #29, segundo do plano IndieAuth completo (#28 descoberta e
metadata → #29 autorização → #30 token → #31 integração e prova).
A descoberta e a metadata são a SPEC-012; esta fatia serve o
authorization endpoint que o #28 anunciou (`/auth/authorize`). A troca
do código por token é do #30 — aqui o código é emitido, persistido e
ganha a primitiva de resgate que o #30 liga no HTTP.

IndieAuth é OAuth 2.0 com identidade e cliente como URLs. A
referência normativa é a especificação IndieAuth (living standard),
em especial §3.3 (client identifier), §4.2 (client information
discovery e redirect URL) e §5.2 (authorization request/response);
a referência caseira é a implementação PHP do repo
`lumen/indieinabox` (conceito, não código).

## Superfície

`GET /auth/authorize` (consentimento) e `POST /auth/authorize`
(decisão), no caminho que a constante `AUTHORIZATION_ENDPOINT_PATH`
do adapter anuncia desde o #28. Sem perfil configurado ou sem o
cliente web ativo (segredo de sessão), o endpoint responde o mesmo
503 das rotas `/admin*`: autorizar sem login possível é falha
fechada, nunca consentimento aberto.

## Pedido de autorização

Parâmetros (query no GET, form no POST da decisão):

- `response_type=code` — o único da metadata. O valor legado `id`
  (fluxo só-identidade de revisões antigas da spec) é aceito como
  apelido: força o fluxo de identidade, sem escopo concedido. Outro
  valor é erro.
- `client_id` — URL do cliente, validada no formato da spec §3.3:
  http/https, com caminho, sem fragmento, sem credencial embutida,
  host nome de domínio ou loopback (`127.0.0.1`/`[::1]`), sem
  segmentos `.`/`..` no caminho.
- `redirect_uri` — URL absoluta, sem fragmento.
- `state` — opaco, devolvido intacto no redirect (a spec manda).
- `scope` — opcional, lista separada por espaços. Sem `scope`, é o
  fluxo de identidade: o código só prova quem a operadora é, e o
  token endpoint (#30) NÃO emite access token para ele.
- `code_challenge` + `code_challenge_method=S256` — **PKCE
  obrigatório**. Sem challenge, ou com método diferente de `S256`
  (inclusive ausente, que no RFC 7636 significa `plain`), o pedido é
  recusado. A metadata do #28 já declarava só `S256`; aqui a
  declaração vira regra.

Erro de validação **antes** de o `redirect_uri` ser validado é
página de erro 400 do próprio Trama — nunca redirect. Redirect com
erro só existe depois da validação, para o endereço já provado do
cliente (`error=access_denied` quando a operadora nega).

## Login reaproveitado, com volta

O login é o do cliente web (#11): mesma senha Argon2id, mesmo cookie
de sessão HMAC, mesmo CSRF. Sem sessão válida, o endpoint
redireciona para `/admin/login?next=<authorize>`; o login aprende o
parâmetro `next` nesta fatia, restrito a caminhos locais que
começam pelo authorization endpoint (nada de redirect aberto: é
glue do fluxo, não um encurtador). Com login feito, a operadora cai
de volta no pedido de autorização intacto.

## Descoberta do cliente e validação do redirect_uri

A página do `client_id` é buscada com o `GuardedFetcher` do
servidor — o mesmo fetch validado anti-SSRF do webmention (DNS
conferido, IP pinado, sem proxy), sem cliente novo. Da resposta
saem, na ordem da spec §4.2:

- **Redirects declarados**: valores `rel="redirect_uri"` dos headers
  `Link` e das tags `<link>`/`<a>` do HTML, resolvidos contra a URL
  final da página; ou, se o documento do cliente é o JSON de
  metadata (Client ID Metadata Document), o array `redirect_uris`
  dele — e aí o `client_id` dentro do documento precisa ser a URL
  buscada, senão o documento é ignorado.
- **Nome do cliente**: `client_name` do documento JSON, ou o
  `p-name` do `h-app` do HTML, para a tela de consentimento não
  mostrar só uma URL crua.

Regra de aceite do `redirect_uri` (spec §4.2.2 + §5.2):

- Mesma autoridade do `client_id` (esquema, host e porta efetiva
  iguais): aceito sem declaração — é o caso base do OAuth.
- Autoridade diferente: só aceito com **correspondência exata** na
  lista de redirects declarados. Não declarado é recusa, em página
  de erro, sem redirect.

Se a busca do cliente falha (rede, anti-SSRF, status não-2xx), a
lista de declarados é vazia: vale só a regra da mesma autoridade.
Cliente em loopback, que o fetch de produção nem deve buscar
(spec §4.2), continua conseguindo o caso base.

## Tela de consentimento

HTML server-side no padrão visual do painel (#11), sem JavaScript:

- Quem pede: nome descoberto do cliente (quando há) e o `client_id`
  como link; para onde volta: o `redirect_uri` validado.
- Escopos pedidos que a instância suporta (vocabulário do #28:
  `post:write`, `media:upload`, `reactions:read`) viram checkboxes
  marcados; escopo pedido fora do vocabulário é listado como não
  suportado e nunca é concedido. Fluxo de identidade (sem `scope`
  ou `response_type=id`): a tela diz que é só confirmação de
  identidade, sem acesso concedido.
- Botões **Autorizar** e **Cancelar**, formulário com o CSRF da
  sessão e os parâmetros do pedido em campos ocultos.

O POST da decisão **revalida tudo** — cliente, redirect (buscando a
página do cliente de novo) e PKCE — porque campo oculto é dado de
terceiro. Escopo concedido = marcado ∩ pedido ∩ suportado: nem o
cliente nem um form adulterado ampliam o que a operadora viu.
Negar redireciona com `error=access_denied` (+ `state`).

## Código de autorização

- Valor opaco de 32 bytes aleatórios em hex; no banco, só o SHA-256
  (migração 8, tabela `auth_codes`), como os tokens de API (ADR-005).
- Ligado a `client_id`, `redirect_uri`, escopos concedidos,
  `code_challenge` e método; criado em `created_at`, expira em
  `expires_at` = criação + 600s (o teto de 10 minutos que a spec
  recomenda), consumido em `used_at`.
- Sucesso: redirect 302 para o `redirect_uri` com `code`, `state`
  (quando veio) e `iss` — o issuer da metadata do #28, para a
  validação RFC 9207 do cliente.

### Primitiva de resgate (para o #30)

`trama_identity::redeem_auth_code` é a metade desta fatia que o
token endpoint consome: dado código, `client_id`, `redirect_uri` e
`code_verifier`, devolve a concessão (cliente, redirect, escopos) ou
`None` — sem distinguir o motivo para quem chama, como
`authenticate_api_token`. O primeiro resgate **consome** o código
(marca `used_at` atomicamente) antes de conferir expiração, vínculo
e PKCE S256 (`BASE64URL(SHA256(verifier))` comparado em tempo
constante): tentativa errada queima o código, reuso é impossível, e
o PKCE é conferido sobre o desafio gravado na emissão. O endpoint
HTTP que chama isto é o #30; aqui a primitiva é testada no nível da
identidade/storage, que é onde o aceite do ticket a alcança.

## Fora desta fatia

- `POST /auth/token` e a verificação de perfil de clientes tipo
  IndieLogin: #30. A parte do authorize desse fluxo é só aceitar o
  pedido sem escopo (e o apelido `response_type=id`), já coberta.
- Aceitar o Bearer <redacted> nas rotas de API: #31.
- Revogação de código pela operadora: código vive 10 minutos e é de
  uso único; revogar token emitido é pela via dos tokens (#30).
