# SPEC-011: Moderação operável pela cliente

Ticket #13. Depende de #10 (pipeline e caixa unificada), #11 (cliente
web) e #12 (mídia). ADR-006, decisão 9: moderação desde a saída — foi o
erro do Hubzilla não ter. Esta fatia torna operável pela cliente o que
os tickets anteriores já aplicavam na borda (blocklist no pipeline e no
inbox, visibilidade, tombstone) e fecha os buracos que faltavam:
silenciar, aprovar seguidora pendente, cancelar entrega para domínio
bloqueado e o diário de ações da operadora.

## Semânticas (uma por verbo, sem sinônimo escondido)

- **Bloquear ator**: entra na `blocklist` (`kind=actor`). Efeitos:
  ingestão futura dele é descartada no estágio 1 do pipeline (#10) e,
  retroativamente, **todas as reações vivas dele viram tombstone** —
  é a mesma regra que o ingestor já aplicava quando um candidato de
  ator bloqueado reingressava (lá só a reação do candidato caía; a
  ação manual faz a varredura completa, declarada aqui). Se o ator é
  seguidora, a seguidora é encerrada. Desbloquear **não ressuscita**
  tombstone: o que caiu, caiu; reação nova dele volta a poder entrar.
- **Bloquear domínio**: `blocklist` (`kind=domain`). Efeitos: ingestão
  de qualquer ator do domínio descartada; varredura tombstoneia as
  reações vivas de atores do domínio; e **as entregas pendentes para o
  domínio são canceladas** (item ativo da `federation_queue` com
  destino no domínio vira `dead` com o motivo registrado em
  `last_error`). Entrega já concluída não se desfaz — federação não tem
  undo; o `Delete` de conteúdo próprio é outro caminho (#11).
- **Silenciar domínio**: tabela própria, **não** é blocklist.
  Semântica única: reações vivas de atores do domínio **somem da caixa
  unificada** (página canônica e caixa da operadora consomem a mesma
  consulta, #10) sem rejeitar ingestão, sem tombstone e sem tocar em
  entrega. O dado continua gravado e contável no storage; tirar o
  silêncio devolve a visão exatamente como estava. Silenciar é
  reversible por desenho; bloquear é a ferramenta destrutiva.
- **Remover reação**: tombstone com motivo, registrado no diário de
  moderação. Não apaga a entrada dona da reação.
- **Seguidora pendente** (quando `manuallyApprovesFollowers` está
  ligado, #9): aprovar marca `accepted` e enfileira o `Accept`;
  rejeitar remove a seguidora, enfileira o `Reject` e limpa o pedido
  guardado. Para isso o inbox passa a **guardar a atividade `Follow`
  recebida** (`ap_pending_follows`): `Accept`/`Reject` de verdade
  embutem o `Follow` original — reconstruir um `Follow` com id chutado
  seria mentir para a instância remota.

## Visibilidade `followers` (lacuna fechada nesta fatia)

O modelo do core tinha `public`, `unlisted`, `federated_only` e
`private` — faltava "só seguidoras", que o ActivityPub endereça
naturalmente para a coleção de seguidoras. Entra `Visibility::Followers`
(migração 6 recria `entries` com o novo CHECK, preservando dados):

- Página pública, stream e feeds: **não aparece** (não é conteúdo
  público; a renderização mf2 já só expõe `public`/`unlisted`).
- ActivityPub: federa com `to` = coleção de seguidoras, `cc` vazio —
  o mesmo endereçamento de `federated_only`, com a diferença na face
  web futura (uma página autenticada pode vir a mostrá-la; nesta fatia
  nenhuma das duas aparece na web pública).
- A tela de edição descreve as cinco visibilidades em texto simples,
  com a consequência de cada uma, antes da operadora escolher.

## Diário de moderação (`moderation_log`, migração 7)

Tabela nova, separada do `reaction_ingest_log` (#10): aquele diário é
de decisões **do pipeline** sobre candidatos; este é de ações **da
operadora** — quem-é-ela é sempre a operadora (single-tenant), e a
linha guarda ação, tipo de alvo, alvo, motivo opcional e quando. Ações:
`block_actor`, `unblock_actor`, `block_domain`, `unblock_domain`,
`silence_domain`, `unsilence_domain`, `remove_reaction`,
`approve_follower`, `reject_follower`. A página `/admin/moderation`
lista as últimas ações, a blocklist, os domínios silenciados e as
seguidoras pendentes — é a tela que a Natasha audita depois.

## Fora desta fatia (declarado)

- Moderação automática por palavra-chave ou heurística: **não entra**.
  Decisão humana por ação, registrada.
- `Report`/`Flag` do ActivityPub para instâncias remotas: **não
  entra**. Receber `Flag` continua ignorado com log no inbox (#9);
  enviar relatório para outra instância é outra conversa.
- Fila de revisão prévia de reações (segurar reação até aprovar):
  não entra; a caixa mostra o que entrou e a moderação age sobre ele.

## Árvore de decisão para a Natasha

- Reação incômoda de um domínio barulhento mas não hostil: silenciar
  o domínio (some da caixa, reversível, nada se perde).
- Ator ou domínio hostil: bloquear (ingestão futura descartada,
  passado tombstoneado, entrega pendente para o domínio cancelada).
- Reação isolada ruim de ator ok: remover a reação com motivo.
- Seguidora pendente com aprovação manual ligada: aprovar gera o
  `Accept` enfileirado; rejeitar gera o `Reject` e apaga o pedido.
- Desbloqueou sem querer? As reações tombstoneadas não voltam — é
  proposital: tombstone é também a garantia anti-ressurreição do
  ADR-004, e moderação não fura essa garantia.
