# SPEC-008: Pipeline único de ingestão de reações, caixa unificada e reply routing

Ticket #10. Implementa o ADR-004 como código compartilhado: até o #9,
Webmention (#7) e inbox ActivityPub (#9) gravavam `UniversalReaction`
cada um pelo seu caminho, repetindo blocklist, resolução de alvo, dedup e
tombstone. A partir daqui, **toda** reação passa pelo mesmo pipeline, e
adapter novo só produz `IncomingReactionCandidate` (o DTO que o core já
tinha desde o #3) para herdar tudo.

## Fronteira: crate `trama-reactions`

O ingestor não mora no `trama-core` (que é domínio puro, sem I/O — é o
que mantém o objeto de post genérico e indeformável) nem dentro do
`trama-server` (que é transporte HTTP; a CLI e o cliente #11 também
precisam ingerir e consultar). Ele é a crate entre o storage e os
adapters:

- depende de `trama-core` (tipos), `trama-storage-sqlite` (persistência
  concreta, como todo o resto do sistema usa) e dos adapters IndieWeb
  (sanitização allowlist compartilhada) e ActivityPub (montar a
  atividade de resposta) — nunca o contrário: adapter não conhece o
  pipeline, só o candidato;
- expõe `ReactionIngestor` (ingestão e tombstone), `unified_inbox`
  (caixa unificada) e `route_reply`/`enqueue_reply` (reply routing).

## Estágios da ingestão, nesta ordem auditável

`ReactionIngestor::ingest(candidate, now) -> IngestOutcome`:

1. **Blocklist** — ator por `native_id`, por `profile_url` e pelo
   identificador externo (o `is_blocked` do storage cobre ator exato e
   domínio do host). Bloqueado não grava; se já havia reação viva dele,
   ela é tombstonada agora (bloqueio posterior também limpa o passado,
   como o Webmention já fazia).
2. **Resolução de alvo** — para cada identificador do candidato, nesta
   ordem: `entries.canonical_url` → sindicação `(protocol, external_id)`
   → sindicação por CID → reação já ingerida (resposta aninhada herda a
   entrada da raiz e ganha `parent_reaction_id`; resposta a resposta
   nunca é descartada). `parent_external_id` explícito é tentado por
   último. Nenhum alvo local = descarte silencioso, sem erro e sem lixo
   no banco (ADR-004).
3. **Anti-eco** — descarta quando: o ator é a própria operadora
   (`native_id` ou `profile_url` igual ao actor AP da casa, ou handle da
   casa em URL do próprio domínio); ou o candidato **é** o nosso próprio
   conteúdo voltando (o `external_id` resolve como sindicação nossa —
   cópia bridged do post não é reação). Reação ingerida nunca entra na
   fila de saída: o pipeline não enfileira nada, em nenhum estágio.
4. **Dedup** — `(protocol, external_id)`: tombstone existente descarta
   sem ressuscitar; reação viva é atualizada pelo upsert do storage,
   que preserva `id` e `parent_reaction_id`.
5. **Sanitização e gravação** — `content_html` cru do candidato passa
   pela allowlist compartilhada e pelo teto de 10 mil caracteres (o
   mesmo teto declarado no #7 e no #9) antes do upsert com o payload
   original guardado.

Cada decisão — gravou, atualizou, ou descartou e **por quê** — é
registrada na tabela leve `reaction_ingest_log` (migração 5: protocolo,
external_id, desfecho, motivo, instante). Auditoria em tabela, não só
log de texto: a Natasha e o cliente (#11) consultam sem raspar stdout.
A tabela é append-only e sem poda nesta fatia (single-tenant; poda é
decisão futura com número real de volume).

`ReactionIngestor::tombstone(protocol, external_id, now)` é a porta
única de exclusão vinda da origem (Delete AP, Undo, source de
webmention removida/404): delega ao `delete_reaction_at` do storage e
audita quando havia reação viva.

## Migração dos chamadores

- **Webmention** (`trama-server::webmention`): a verificação continua
  na borda (fetch guardado, link confirmado, source sumiu → tombstone
  pelo pipeline; menção da própria casa continua cortada na verificação,
  regra da porta). O que muda é o trecho final: em vez de consultar
  blocklist e montar `UniversalReaction` na mão, monta o candidato e
  chama o pipeline; `Outcome` observável não muda.
- **Inbox AP** (`trama-server::ap_inbox`): assinatura, cache de ator e
  idempotência por atividade continuam na borda (estágio 1 do ADR-004).
  `Create`/`Update` e `Like`/`Announce` montam candidato (o alvo inclui,
  por último, a URL canônica da entrada da reação já existente — é o que
  preserva o comportamento do `Update` sem `inReplyTo` útil); `Delete`
  e `Undo` de Like/Announce passam pelo `tombstone` do pipeline. A
  checagem de autoria (`attributedTo` ≠ quem assinou) continua na borda.

## Caixa unificada

`unified_inbox(store, entry_id, InboxFilter) -> UnifiedInbox`:

- reações da entrada ordenadas por `created_at, id` (ordem de conversa,
  a mesma da página atual), com filtro opcional por protocolo;
- contadores por tipo e por protocolo, calculados sobre as reações
  vivas do conjunto filtrado;
- `include_tombstoned`: quando ligado, reações excluídas entram na
  lista marcadas `tombstoned: true` — é o estado de moderação que o
  storage já sabe (moderação completa é o #13; aqui nada se esconde do
  que já está gravado);
- a página canônica passa a consumir esta consulta (só vivas, sem
  filtro), sem mudar o HTML renderizado.

## Reply routing: resposta só pela rede de origem

`route_reply(reaction, ap_inbox) -> ReplyRoute` é função pura:

- reação `indie_web` → canal Webmention, alvo = a source da menção
  (`external_id` da reação);
- reação `activity_pub` → canal ActivityPub, destino = inbox pessoal do
  ator (resolvida do cache de atores remotos por quem chama);
- qualquer outro protocolo → `None`: sem adapter de saída, sem canal —
  responder nunca cruza rede e nunca cai num canal "parecido".

`enqueue_reply(store, reaction, reply_entry, now)` enfileira **um**
item na `federation_queue`, no formato que os workers existentes já
consomem: `webmention-out:{source}` com o payload de saída do #7, ou
`ap:{inbox}#{activity-id}` com o `Create` montado pelo adapter AP do
#8. Os dois formatos são o contrato da fila, agora escritos num lugar
só do lado da ingestão (os workers do servidor não mudam).

## Fora desta fatia

- **Polling/backfill** (REQ Nostr, `getLikes` ATProto do ADR-004): sem
  fonte definida nesta fatia — os dois protocolos nem adapter têm.
  Quando entrarem, entram como produtores de candidatos.
- Moderação completa (fila de revisão, ocultar, aprovar): ticket #13.
  Aqui a caixa só expõe o tombstone que o storage já conhece.
- UI da caixa unificada: ticket #11 consome `UnifiedInbox`.
