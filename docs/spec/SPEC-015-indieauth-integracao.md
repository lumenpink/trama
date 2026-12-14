# SPEC-015: IndieAuth — Bearer nas rotas de API (a régua de escopo)

Ticket #31, quarto e último do plano IndieAuth completo (#28
descoberta e metadata → #29 autorização → #30 token → #31
integração e prova). Esta SPEC é a nota de consolidação do plano:
não repete as anteriores, aponta para elas — SPEC-012 (descoberta
e metadata), SPEC-013 (authorization endpoint, consentimento,
PKCE) e SPEC-014 (token endpoint, cofre com origem, verificação).
O que ela desenha é a peça que faltava entre o token emitido e as
operações da API: **quem confere o Bearer e o escopo, e com que
respostas**.

A prova viva externa do ticket (login no IndieLogin com o domínio
de produção e os Receiver Tests do webmention.rocks) depende de
deploy, que é processo da operadora, e fica registrada como
pendente no próprio ticket — esta SPEC cobre só a parte de código.

## O achado que define a fatia

Investigando o `trama-server`, a autenticação por Bearer/token é
conferida hoje em **um único lugar**: o `GET /auth/token` do #30
(verificação para servidores de recurso), que já aceita os dois
tipos de token — é o mesmo cofre — mas não confere escopo por
operação, porque verificar é justamente devolver os escopos a quem
vai conferir.

**Não existe rota de API com token.** Criar e editar posts, enviar
mídia e ler as reações recebidas existem só como fluxos do painel
`/admin/*`, atrás de cookie de sessão e CSRF (SPEC-009/SPEC-010) —
nenhum deles aceita token de API hoje. Criar essas operações
(Micropub e afins) é fatia futura, fora deste ticket: a régua do
#31 nasce como guarda compartilhada, provada por testes de
integração, pronta para a primeira rota de API consumir — e a
autenticação do endpoint de verificação passa a usar a mesma
guarda, para a régua ser uma só também no código.

## A régua (`trama_server::api_auth`)

Módulo novo do servidor, três funções e uma composição:

- `bearer_token(headers)` — extrai o token do
  `Authorization: Bearer <token>` (esquema sem caixa, token não
  vazio). É a extração que o `token_verify` fazia inline; agora
  mora num lugar só.
- `authenticate_bearer(state, headers)` — autentica contra o
  cofre pela `trama_identity::authenticate_api_token` (a mesma dos
  tokens de API e da verificação). Ausente, malformado,
  desconhecido, revogado ou erro interno: `401` com
  `{"error": "invalid_token"}` — um caso só, sem distinguir o
  motivo, a postura anti-oráculo de todo o plano. Vale para token
  de qualquer origem: `api` e `indieauth` passam pela mesma porta.
- `require_scope(info, escopo)` — token válido sem o escopo da
  operação: `403` com `{"error": "insufficient_scope", "scope":
  "<exigido>"}` e o cabeçalho `WWW-Authenticate: Bearer
  error="insufficient_scope", scope="<exigido>"` (RFC 6750 §3).
  Com o escopo, devolve a identidade do token (`ApiTokenInfo`:
  origem, cliente, escopos) para o handler usar.
- `authorize_api(state, headers, escopo)` — a composição das
  duas: é a chamada que uma rota de API faz antes de operar.

Os escopos são os canônicos do ADR-005, os mesmos da metadata e
do consentimento: `post:write` (criar/editar post),
`media:upload` (enviar mídia), `reactions:read` (ler as reações
recebidas). As constantes vivem no módulo (`SCOPE_POST_WRITE`,
`SCOPE_MEDIA_UPLOAD`, `SCOPE_REACTIONS_READ`).

O `GET /auth/token` é refeito sobre `authenticate_bearer`, sem
mudança de comportamento: verificação continua sem escopo exigido
— ela é a ferramenta dos servidores de recurso, não uma operação.

## O que ficou sem superfície (registro)

Sem rota de API, não há onde ligar o `403` em produção neste
ticket — ligar a régua em fluxo de painel (sessão) estaria errado:
painel não é API e não passa a aceitar Bearer por este ticket.
Fica registrado o que cada escopo espera, para a fatia que criar
a operação:

| Escopo | Operação futura | Hoje |
| --- | --- | --- |
| `post:write` | criar/editar post por API (Micropub) | só o compositor do painel |
| `media:upload` | upload de mídia por API | só o upload do painel |
| `reactions:read` | leitura das reações por API | só a caixa do painel |

## Aceite (o do ticket, na parte de código)

- Operação de API (rota-sonda dos testes, sobre a guarda real)
  com token IndieAuth do escopo certo: passa, com a identidade do
  token entregue ao handler.
- Token válido sem o escopo da operação: `403`
  `insufficient_scope`, nas duas origens.
- Token revogado, desconhecido, ausente ou malformado: `401`.
- Token de API comum segue funcionando como antes: autentica e
  passa onde tem o escopo — mesma régua, sem caminho separado.
- Documentação em `docs/OPERACAO.md` (seção de IndieAuth:
  autenticação de cliente, escopos, revogação pela CLI, estado da
  superfície e a prova viva pendente).
