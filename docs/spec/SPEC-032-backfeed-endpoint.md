# SPEC-032: Backfeed fase 1 — `POST /backfeed`

Ticket #77, primeira entrega do #73. Desenho fechado no grill
de 2026-12-20 (D1–D5, registro integral em
`REGISTRO-DECISOES-BACKFEED-2026-12-20.md`): porta nova de
ingestão, coletor externo, Trama sem credencial de silo. Esta
spec fixa como as decisões pousam no código que existe — e
registra onde o código obrigou a traduzir a decisão.

## A porta (D1)

- `POST /backfeed`, JSON, autenticado por Bearer do cofre com
  escopo novo **`reactions:write`** (constante em `api_auth`,
  descrição no consentimento IndieAuth). A store é por
  tenant: token de outro tenant não autentica nesta — 401,
  sem escrever nada.
- Erros na família das rotas de API: 401 `invalid_token`,
  403 `insufficient_scope`, 400 `invalid_request` com
  `error_description` nomeando o campo, 404 `not_found` pra
  alvo ou reação inexistente. Nada é descartado em silêncio.

## O corpo

```json
{
  "alvo": "https://www.instagram.com/p/DhEdk2Oj9uK/",
  "fonte": "instagram",
  "tipo": "like",
  "autor": { "nome": "Maria", "url": "https://www.instagram.com/maria" },
  "conteudo": "texto do comentário",
  "publicado_em": "2026-12-17T15:04:05Z",
  "id_externo": "1789...",
  "url_origem": "https://www.threads.net/@maria/post/..."
}
```

- `alvo`: a URL da cópia no silo (a `syndication` declarada
  da entrada) ou a URL canônica. Resolve pela tabela de
  sindicação (qualquer protocolo) ou pela canônica; sem
  entrada local, 404 nomeado.
- `fonte`: o silo, em `[a-z0-9_-]+`. Dela deriva o protocolo
  gravado: `backfeed:<fonte>`.
- `tipo`: `like` ou `comment` na v1 (D5). Fora disso, 400.
- `autor`: perfil do silo (D3) — `nome` e `url` http(s)
  obrigatórios; viram nome, `native_id` e `profile_url` do
  ator. Nunca conta local.
- `conteudo`: texto puro, obrigatório em `comment`,
  ignorado em `like`. Vira HTML escapado em `<p>`, sanitizado
  pela allowlist da casa, com o teto de 10 mil caracteres do
  ingestor.
- `publicado_em`: RFC 3339 válido, vira o `created_at`.
- `id_externo`: o id da reação no silo, não vazio.
- `url_origem` (opcional): o permalink da reação no silo.
- `removida` (opcional, default `false`): com `true`, o
  pedido é a sinalização de remoção — só `alvo`, `fonte` e
  `id_externo` são exigidos.

Resposta: `201` quando grava reação nova; `200` em
atualização, restauração, remoção e reenvio idêntico. Corpo
`{"status": "stored|updated|restored|removed|noop", "id":
"<id local>"}` (`removed`/`noop` de remoção sem `id` novo).

## A gravação (D2)

- Reusa a tabela `reactions`: a chave `(protocol,
  external_id)` com `protocol = backfeed:<fonte>` é a chave
  (tenant, silo, id externo) da D2 — a store já é por tenant.
- Migração 11: a `reactions` é recriada com o CHECK de
  protocolo estendido (`... OR protocol LIKE 'backfeed:%'`),
  a coluna `held INTEGER NOT NULL DEFAULT 0`, e nasce a
  tabela `reaction_versions` (conteúdos anteriores das
  reações, em ordem).
- Reenvio idêntico é `noop`. Reenvio com conteúdo novo é
  **edição**: o conteúdo anterior vai pra `reaction_versions`
  antes da troca — histórico mantido, como manda a emenda da
  Lumen na D2. Edição não muda o estado de moderação.
- Remoção é **soft delete** (`deleted_at`), registro mantido.
  Reenvio comum de reação removida **restaura** a linha
  (o silo desfez a remoção), com edição se o conteúdo mudou.
- O modelo do Tekó não tem variante pra `backfeed:<silo>`:
  o texto do protocolo mora no banco e no `raw_payload`
  (o payload inteiro é guardado); na leitura pro modelo, a
  conversão leniente existente cai em `Protocol::Local`.
  Efeito visível conhecido: o selo de origem renderizado de
  uma reação de backfeed diz "Local" nesta fase — a
  atribuição de verdade é o autor do silo e o link de
  origem. Corrigir o selo pede variante nova no Tekó, fora
  desta fatia.

## Moderação (D3) — tradução registrada

A D3 manda o comentário nascer "na fila de moderação
existente". Conferido no código: **não existe fila de
aprovação de reações** — a moderação de reações hoje é
reativa (caixa de reações da operadora, tombstone, blocklist,
silêncio de domínio). A tradução fiel construída aqui:

- Comentário de backfeed nasce **retido** (`held = 1`): fora
  da página pública e dos contadores, visível na caixa de
  reações da operadora marcado como aguardando aprovação.
- A caixa ganha a ação **Aprovar** (`POST
  /admin/reactions/{id}/approve`, com CSRF e linha no diário
  de moderação, no molde da ação de apagar): aprovar libera
  a retenção e o comentário renderiza.
- Like nasce liberado, como manda a D3.
- A retenção é filtrada na caixa unificada
  (`unified_inbox`): sem `include_tombstoned` (a leitura
  pública), retida não aparece nem conta; com ele (a visão
  da operadora), aparece marcada com `held`.

## O link de origem (D3)

O modelo de reação não tem campo pra URL da reação — o link
de origem entra no fim do conteúdo gravado, como parágrafo
final: `<p><a href="{url_origem ou alvo}">comentário
original</a></p>`, gerado na ingestão a partir de campos
imutáveis da reação (a URL não muda entre edições, então o
histórico de versões fica consistente). Sem `url_origem`,
o link é pro post no silo (o `alvo`) — nunca se fabrica
permalink que o silo não expõe.

## Fora desta fatia

- O coletor (D1: externo, trabalho da Blau) e qualquer
  chamada a API de silo.
- Threads/Facebook no coletor (fase 3); compartilhamentos
  (D5); variante de protocolo no Tekó pro selo de origem.

## Contrato

O contrato do endpoint pra quem escreve o coletor está em
`docs/dev/backfeed.md`.
