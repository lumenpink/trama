# SPEC-034: Backfeed — foto do autor e ator canônico

Ticket #100. O backfeed (SPEC-032) grava a reação com o autor
(nome e URL do perfil), mas a foto de perfil de quem reagiu não
atravessa: `BackfeedAuthor` não tem campo de foto e o handler
grava `avatar_url: None`. A página renderiza o avatar quando ele
existe (o modelo `UniversalReaction.actor.avatar_url` e a coluna
`actor_avatar_url` já estão no ar, alimentados por outros
caminhos) — falta o backfeed alimentar e a semântica de ator.

## Decisão — ator canônico (Lumen, 2026-12-23)

Discutidas foto-por-interação (snapshot em cada reação) e
objeto canônico por usuário, vale o **ator canônico**:

- O ator é `nome`, `link` (URL do perfil) e `foto`. As reações
  referenciam o ator; nenhuma reação guarda retrato próprio.
- Chave do ator: `(protocolo, actor_native_id)` — no backfeed, o
  `native_id` é a URL do perfil no silo. A mesma pessoa em dois
  silos são dois atores; fusão de identidades entre silos está
  fora de escopo.
- **Propagação:** nome ou foto novos atualizam o ator, e todas
  as reações dele — antigas inclusive — renderizam a identidade
  atual. Fundamento registrado no ticket: "a gente respeita a
  identidade e o direito de autoidentificação" — quem define
  como a pessoa aparece é ela, na versão atual.
- **Não-apagamento:** reenvio sem `foto` não apaga a foto que o
  ator já tem; só atualiza quando o campo vem. (O `nome` é
  obrigatório no payload, então sempre vem; vale a mesma
  propagação.)

## Contrato

`POST /backfeed`, `autor` ganha o campo opcional:

```json
"autor": {
  "nome": "Agatha ☆",
  "url": "https://www.instagram.com/lohntra",
  "foto": "https://blau.2lp.in/media/<hash>.jpg"
}
```

- `foto` ausente ou nula: sem mudança (não-apagamento).
- `foto` presente: deve ser URL http(s) válida; inválida → 400,
  como já é com `autor.url`.
- Alinhamento mf2: é o `u-photo` do h-card do autor — o mesmo
  campo que o adaptador de Webmention já lê.

## Hospedagem (desenho do coletor, fora do servidor)

A URL de `foto` deve ser a **cópia local** da foto (mídia do
próprio Trama, via `/micropub/media`), nunca a URL do CDN do
silo: ela é assinada e expira. O servidor não busca nada no
silo (D1 da SPEC-032); quem baixa, hospeda e referencia é o
coletor externo. O servidor só valida a forma da URL, como faz
com qualquer URL do payload.

## Implementação

1. `BackfeedAuthor.foto: Option<String>`; o handler valida e
   grava em `actor.avatar_url` (hoje `None` fixo).
2. **Propagação na ingestão:** ao gravar uma reação (create ou
   update), o estado efetivo do ator — nome, `profile_url` e
   `avatar_url` resultantes do merge (campo presente vence;
   `foto` ausente preserva) — é aplicado a **todas** as reações
   do mesmo `(protocolo, actor_native_id)` no armazenamento,
   na mesma operação. Sem migração: as colunas `actor_*` já
   existem por linha; a propagação é a escrita que mantém as
   linhas do mesmo ator coerentes.
3. A detecção de mudança do handler (que decide `updated` ×
   `noop`) passa a considerar nome e foto do ator, não só
   `profile_url` e conteúdo.
4. Renderização: nenhuma mudança — `render.rs` já emite o
   `<img class="u-photo">` do autor quando `avatar_url` existe,
   na página pública; a caixa de moderação usa o mesmo ator.

## Testes

- Payload com `autor.foto` válida → reação gravada com
  `avatar_url`; página da entrada renderiza o `<img>`.
- `foto` inválida (não-URL, esquema não-http) → 400.
- Reenvio sem `foto` de ator que já tem foto → foto preservada
  (e status coerente: sem outra mudança, `noop`).
- Reenvio com foto nova → foto atualizada na reação **e** nas
  demais reações do mesmo ator (outra entrada, mesmo silo).
- Reenvio com nome novo → nome propagado pras demais reações
  do ator.
- Atores de silos diferentes com o mesmo nome não se misturam
  (chave inclui o protocolo).

## Fora de escopo

- Coleta recorrente e a coleta em si (ato do coletor externo).
- Fusão de identidades entre silos.
- Busca server-side de foto em URL de silo.

## Validação (2026-12-24)

- Suíte completa: 300 testes verdes (297 anteriores + 3 de
  mudança de campo único acrescentados na fase de mutação).
- Mutação restrita ao diff: 11 mutantes, **10 pegos, 1
  inviável, 0 escapando**. A primeira rodada deixou escapar os
  três `||`→`&&` da detecção de mudança; os testes de mudança
  de campo único (só foto, só nome, só URL do perfil) os pegam.
- Higiene: `cargo fmt --check` e `clippy --all-targets
  -D warnings` limpos.
