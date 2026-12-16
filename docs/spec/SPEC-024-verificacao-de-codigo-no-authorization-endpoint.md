# SPEC-024: IndieAuth — verificação de código no authorization endpoint

Ticket #60, achado da prova viva do #31 (2026-12-16, no tenant
blau.2lp.in): o login de identidade no webmention.rocks falha porque
falta a perna de **autenticação** do IndieAuth. A descoberta e a
metadata são a SPEC-012; o authorization endpoint é a SPEC-013; a
troca do código no token endpoint é a SPEC-014. Esta fatia liga no
próprio authorization endpoint a verificação de código que o fluxo
sem escopos consome — reusando a mesma primitiva de resgate do #30
(`trama_identity::redeem_auth_code`), sem rota nova e sem mudar o
token endpoint.

A referência normativa é a especificação IndieAuth (living
standard), §5.2.2 (authorization response) e o fluxo de
autenticação: emitido o código, o cliente o verifica com um POST ao
**authorization endpoint** (não ao token endpoint), porque nenhum
access token está em jogo — só a prova de quem a operadora é. O
webmention.rocks e o IndieLogin são esse cliente.

## Superfície

O `POST /auth/authorize` passa a ter **dois formatos**, distinguidos
pelos campos presentes no corpo urlencoded:

- **Decisão da operadora** (o de sempre, SPEC-013): traz o campo
  `decision` (com `csrf`, sessão e os parâmetros do pedido em campos
  ocultos). Segue intacto, com sessão, CSRF e revalidação inteira.
- **Verificação de código** (novo): traz `code` e **não** traz
  `decision`. É um POST de máquina para máquina, sem sessão — a
  prova é o próprio código, como no token endpoint.

Sem perfil configurado, a verificação responde o mesmo 503 das
demais rotas: sem issuer não há identidade para provar. A exigência
de cliente web ativo (segredo de sessão) é da perna de
consentimento; a verificação não depende dela.

## Verificação (`POST /auth/authorize` com `code`)

Corpo `application/x-www-form-urlencoded` com:

- `grant_type=authorization_code` — o único grant. Valor diferente
  é `unsupported_grant_type`. Ausente é aceito como
  `authorization_code`, na mesma postura do token endpoint
  (SPEC-014): clientes IndieAuth antigos omitem o campo, e a
  verificação continua exigindo código, vínculo e PKCE.
- `code` — o código de autorização emitido pela SPEC-013.
- `client_id` e `redirect_uri` — idênticos aos da emissão.
- `code_verifier` — o verificador PKCE; o authorize exige PKCE
  S256 desde o #29, então a verificação também o exige.

Parâmetro obrigatório faltando é `invalid_request`. A verificação
chama `redeem_auth_code`: o primeiro resgate **consome** o código
antes de validar vínculo e PKCE, então tentativa errada queima o
código, e código reutilizado é `invalid_grant` como qualquer outro
desencontro (desconhecido, expirado, já usado, vínculo ou PKCE
errados) — um erro só, sem distinguir o motivo para quem chama,
na postura anti-oráculo do #29/#30.

Respostas (JSON, sempre com `Cache-Control: no-store`):

- **Sucesso**: `200` só com `me` — a URL do perfil da operadora (a
  base da instância com barra final, a página canônica do
  `h-card`). Nenhum access token nasce neste caminho, mesmo se o
  código tiver sido emitido com escopos: token é assunto exclusivo
  do token endpoint. Nenhuma linha é gravada no cofre.
- **Erro**: HTTP 400 com JSON só com o campo `error`
  (`invalid_request`, `invalid_grant` ou
  `unsupported_grant_type`), no formato OAuth (RFC 6749 §5.2) que o
  token endpoint já usa — nenhum detalhe interno no corpo, nunca.
  Falha nossa (banco) é 500 com `server_error`, idem.

## Fora de escopo

- O token endpoint (`POST /auth/token`) não muda: quem pede access
  token continua trocando lá.
- A prova viva em si (login no webmention.rocks e os Receiver
  Tests R1/R2) é do #31, com a operadora — esta fatia só destrava.
