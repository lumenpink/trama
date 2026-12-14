# SPEC-012: IndieAuth — descoberta e metadata dos endpoints

Ticket #28, primeiro do plano IndieAuth completo (#28 descoberta e
metadata → #29 autorização → #30 token → #31 integração e prova).
Decisão da operadora em 2026-12-14: implementar IndieAuth inteiro
antes dos testes formais externos de webmention. A referência caseira
é a implementação PHP do repo `lumen/indieinabox` (conceito, não
código). ADR-005 já previa IndieAuth com tokens Bearer de escopo
restrito; ADR-006 o adiou para depois da primeira fatia.

IndieAuth é um subset de OAuth 2.0 em que a identidade é a URL do
perfil (`me`). A descoberta é o contrato público da fatia: um cliente
que conhece só a URL da operadora encontra os endpoints sem
configuração manual, e a metadata diz o que eles aceitam. Os fluxos
de autorização (#29) e de token (#30) NÃO fazem parte desta fatia —
aqui os endpoints são anunciados e descritos, ainda não servidos.

## Endpoints anunciados

Caminhos fixos, no mesmo estilo das demais superfícies do servidor
(`/webmention`, `/ap/*`, `/admin/*`):

- Authorization endpoint: `{base}/auth/authorize`
- Token endpoint: `{base}/auth/token`

`{base}` é a `base_url` do perfil da operadora, sem barra final
duplicada (a normalização é a mesma já usada no anúncio do
webmention).

## Canais de descoberta (os dois, como no webmention)

1. **HTTP `Link` header da home** (`GET /`): além do
   `rel="webmention"` existente, a resposta passa a carregar
   `<{base}/auth/authorize>; rel="authorization_endpoint"` e
   `<{base}/auth/token>; rel="token_endpoint"`.
2. **Tags `<link>` no HTML**: o `page_shell` do adapter IndieWeb,
   que já emite `<link rel="webmention">` em todas as páginas,
   passa a emitir também
   `<link rel="authorization_endpoint" href="{base}/auth/authorize">`
   e `<link rel="token_endpoint" href="{base}/auth/token">`.

## Fonte única dos caminhos

Os caminhos dos endpoints são constantes públicas do adapter
IndieWeb (`AUTHORIZATION_ENDPOINT_PATH`, `TOKEN_ENDPOINT_PATH`).
HTML, `Link` header e metadata consomem as mesmas constantes: é
impossível anunciar uma URL na home e declarar outra na metadata.

## Metadata (RFC 8414)

`GET /.well-known/oauth-authorization-server` responde
`application/json`, montada do perfil da operadora (sem perfil
configurado, o mesmo 503 das demais rotas):

- `issuer`: a `base_url` da instância, sem barra final.
- `authorization_endpoint` e `token_endpoint`: as URLs anunciadas.
- `response_types_supported`: `["code"]`.
- `grant_types_supported`: `["authorization_code"]`.
- `code_challenge_methods_supported`: `["S256"]` — PKCE é
  obrigatório no fluxo do #29; `plain` não entra.
- `token_endpoint_auth_methods_supported`: `["none"]` — cliente
  IndieAuth é público por desenho (`client_id` é uma URL, sem
  segredo); declarar o default do RFC (`client_secret_basic`)
  seria mentir sobre o #30.
- `scopes_supported`: o vocabulário de escopos que os tokens do
  Trama já usam (formato `recurso:ação` da `trama-identity`,
  lista canônica do ADR-005): `post:write`, `media:upload`,
  `reactions:read`. A constante vive no servidor
  (`indieauth::SUPPORTED_SCOPES`) e é a mesma que o #30 vai
  conferir na emissão.

## Fora desta fatia

- Servir `GET /auth/authorize` e `POST /auth/token`: #29 e #30.
  Até lá, os caminhos anunciados caem no 404 padrão — a descoberta
  e a metadata já estão estáveis para os clientes se programarem.
- Aceitar Bearer IndieAuth nas rotas de API e a prova viva no
  IndieLogin/webmention.rocks: #31.
