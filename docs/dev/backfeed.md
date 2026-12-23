# Backfeed — contrato do `POST /backfeed`

Contrato do endpoint de ingestão de reações de silo
(trama#77, SPEC-032). Quem consome é o **coletor externo**:
ele lê as reações nos silos com as credenciais dele e empurra
pra cá já normalizadas. O Trama não guarda credencial de
silo nenhum e não chama API de silo.

## Autenticação

`Authorization: Bearer <token>` — token do cofre do tenant
(API ou IndieAuth) com o escopo **`reactions:write`**. O
token é do tenant dono das entradas: token de outro tenant
não autentica aqui.

## Pedido

`POST /backfeed`, `Content-Type: application/json`:

```json
{
  "alvo": "https://www.instagram.com/p/DhEdk2Oj9uK/",
  "fonte": "instagram",
  "tipo": "comment",
  "autor": { "nome": "Maria", "url": "https://www.instagram.com/maria" },
  "conteudo": "Que foto linda!",
  "publicado_em": "2026-12-17T15:04:05Z",
  "id_externo": "17895607985420056",
  "url_origem": "https://www.threads.net/@maria/post/DhExemplo"
}
```

| Campo | Obrigatório | Regra |
|---|---|---|
| `alvo` | sim | URL http(s) da cópia no silo (a `syndication` declarada da entrada) ou a URL canônica da entrada. |
| `fonte` | sim | Nome do silo, `[a-z0-9_-]+` (ex.: `instagram`, `threads`, `facebook`). |
| `tipo` | sim¹ | `like` ou `comment`. |
| `autor.nome` | sim¹ | Nome de exibição do autor no silo. |
| `autor.url` | sim¹ | URL http(s) do perfil do autor no silo. |
| `autor.foto` | não | URL http(s) da foto de perfil do autor — a **cópia local** hospedada na mídia do Trama, nunca a URL do CDN do silo (assinada, expira). É o `u-photo` do h-card do autor (SPEC-034). |
| `conteudo` | em `comment` | Texto puro do comentário. Ignorado em `like`. |
| `publicado_em` | sim¹ | Quando a reação aconteceu no silo, RFC 3339. |
| `id_externo` | sim | Id da reação no silo. É a chave de deduplicação, junto de `fonte`. |
| `url_origem` | não | Permalink da reação no silo, quando o silo expõe um. Sem ele, o link de origem cai pro `alvo`. |
| `removida` | não | `true` sinaliza remoção no silo (ver abaixo). |

¹ Na sinalização de remoção só `alvo`, `fonte` e `id_externo`
são exigidos; os demais são ignorados.

## Semântica

- **Reenvio é seguro**: a chave é (tenant, `fonte`,
  `id_externo`). Reenvio idêntico não duplica nem altera
  nada. Reenvio com `conteudo` novo é **edição**: o texto
  exibido atualiza e o anterior fica guardado no histórico
  de versões da reação.
- **Like nasce público.** **Comentário nasce retido** na
  moderação: só aparece na página depois que a operadora
  aprovar na caixa de reações.
- **Remoção**: o mesmo endpoint com `"removida": true`
  marca a reação como apagada (some da página; o registro
  fica). Reenviar a reação sem `removida` depois restaura.
- O autor exibido é sempre o perfil do silo; o comentário
  aprovado renderiza com link pro `url_origem` (ou pro
  `alvo`, sem `url_origem`).
- **Ator canônico** (SPEC-034): o autor é um objeto único por
  (`fonte`, `autor.url`) — nome, link e foto. Reenvio com nome
  ou foto novos atualiza o ator e **todas** as reações dele
  passam a exibir a identidade atual, inclusive as antigas.
  Reenvio **sem** `autor.foto` não apaga a foto que o ator já
  tem; só atualiza quando o campo vem.

## Respostas

| Status | Quando | Corpo |
|---|---|---|
| `201` | reação nova gravada | `{"status": "stored", "id": "<id local>"}` |
| `200` | edição, restauração, remoção ou reenvio idêntico | `{"status": "updated"\|"restored"\|"removed"\|"noop", "id": "<id local>"}` |
| `400` | payload inválido | `{"error": "invalid_request", "error_description": "<campo e motivo>"}` |
| `401` | token ausente/inválido | `{"error": "invalid_token"}` |
| `403` | token sem o escopo | `{"error": "insufficient_scope", "scope": "reactions:write"}` |
| `404` | alvo sem entrada local, ou remoção de reação desconhecida | `{"error": "not_found", "error_description": "..."}` |

Nada é descartado em silêncio: payload que não grava é erro
nomeado.
