# SPEC-014: IndieAuth — token endpoint e verificação de token

Ticket #30, terceiro do plano IndieAuth completo (#28 descoberta e
metadata → #29 autorização → #30 token → #31 integração e prova).
A descoberta e a metadata são a SPEC-012; o authorization endpoint
é a SPEC-013. Esta fatia liga no HTTP a primitiva de resgate que o
#29 deixou pronta (`trama_identity::redeem_auth_code`): o
`POST /auth/token` troca o código de autorização por access token,
e o `GET /auth/token` é o endpoint de verificação que servidores de
recurso (o Micropub de amanhã, clientes de hoje) usam para validar
um Bearer. As rotas de API passarem a aceitar esse Bearer é o #31.

A referência normativa é a especificação IndieAuth (living
standard), §5.3 (token endpoint) e §6 (token verification), sobre o
OAuth 2.0 (RFC 6749 §5) e o OAuth 2.0 Security BCP; a referência
caseira é a implementação PHP do repo `lumen/indieinabox`
(conceito, não código).

## Superfície

`POST` e `GET /auth/token`, no caminho que a constante
`TOKEN_ENDPOINT_PATH` do adapter anuncia desde o #28. Sem perfil
configurado, os dois verbos respondem o mesmo 503 das demais rotas:
sem issuer não há token nem verificação.

## Troca do código (`POST /auth/token`)

Corpo `application/x-www-form-urlencoded` com:

- `grant_type=authorization_code` — o único grant. Valor diferente
  é `unsupported_grant_type`. Ausente é aceito como
  `authorization_code`: clientes IndieAuth antigos omitem o campo,
  e a troca continua exigindo código, vínculo e PKCE.
- `code` — o código de autorização emitido pelo #29.
- `client_id` e `redirect_uri` — precisam ser idênticos aos da
  emissão; a comparação é a da primitiva de resgate.
- `code_verifier` — o verificador PKCE cujo desafio S256 foi
  gravado na emissão.

Parâmetro obrigatório faltando é `invalid_request`. A troca chama
`redeem_auth_code`: o primeiro resgate **consome** o código antes
de validar vínculo e PKCE, então código com verificador errado
está queimado, e código reutilizado é `invalid_grant` como
qualquer outro desencontro (desconhecido, expirado, já usado,
vínculo ou PKCE errados) — um erro só, sem distinguir o motivo
para quem chama, como manda a postura anti-oráculo do #29.

Respostas (JSON, sempre com `Cache-Control: no-store`):

- **Com escopos concedidos**: `200` com `me`, `access_token`,
  `token_type: "Bearer"` e `scope` (os escopos concedidos,
  separados por espaço). O access token é emitido na hora, pela
  `trama-identity`, e aparece uma única vez — aqui.
- **Sem escopos (fluxo de identidade)**: `200` só com `me`. É a
  resposta que o IndieLogin consome: o código provou quem a
  operadora é, e nenhum acesso foi concedido, então nenhum token
  nasce. Nenhuma linha é gravada no cofre neste caminho.

`me` é a URL do perfil da operadora: a base da instância com barra
final (a página canônica, o `h-card` da home).

Erros são o formato de erro do OAuth (RFC 6749 §5.2): corpo JSON
`{"error": "..."}` com HTTP 400 — `invalid_request`,
`invalid_grant`, `unsupported_grant_type`. Nada de detalhe interno
(mensagem de banco, de parse) vaza no corpo.

## O cofre: origem do token (migração 9)

O access token mora onde os tokens de API já moram: a tabela
`api_tokens`, só o SHA-256, com os escopos concedidos. A migração 9
adiciona duas colunas, sem tocar nas linhas existentes:

- `origin TEXT NOT NULL DEFAULT 'api'` — quem emitiu: `api` (a CLI
  da operadora, o que já existia) ou `indieauth` (o token endpoint,
  com consentimento).
- `client_id TEXT` — a URL do cliente IndieAuth, quando a origem é
  `indieauth`; `NULL` para token de API.

Token IndieAuth nasce com nome derivado do cliente
(`indieauth:<client_id>`), para a listagem da CLI contar a história
sem coluna nova na saída além da origem. A CLI não filtra por tipo:
`token-list` mostra os dois tipos (com a origem), e `token-revoke`
revoga qualquer um pelo id — revogação é uma via só, como o ticket
pede.

Token de API **não ganha expiração** nesta fatia (os de API também
não têm): validade de Bearer se encerra por revogação, e a
verificação abaixo é quem faz isso valer.

## Verificação (`GET /auth/token`)

`Authorization: Bearer <token>` no mesmo caminho, o padrão de
token verification da IndieAuth:

- Token válido (existe, não revogado): `200` JSON com `me`,
  `client_id` e `scope` (escopos separados por espaço). Para token
  de API, `client_id` é `null` — ele não nasceu de cliente nenhum —
  e a verificação serve igual: é a mesma régua para os dois tipos.
  A conferência carimba o `last_used_at`, como a autenticação de
  token de API já fazia.
- Sem header, header malformado, token desconhecido ou revogado:
  `401`, um caso só, sem distinguir o motivo.

## Aceite (o do ticket, em testes de integração)

- Código → token → verificação devolve `me` e escopos corretos.
- PKCE errado queima o código e falha; código reutilizado falha.
- Fluxo de identidade devolve `me` sem `access_token` e sem gravar
  token.
- Token revogado falha na verificação com 401.
- Token de API comum e token IndieAuth coexistem: os dois
  verificam, cada um com a sua origem e o seu `client_id`.
