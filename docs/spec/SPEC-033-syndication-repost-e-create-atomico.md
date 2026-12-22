# SPEC-033: Syndication — repost após soft delete e create atômico

Ticket #92. A escrita da `syndication` (#76, SPEC-028) funciona
para a primeira declaração, mas quebra no fluxo POSSE de
apagar-e-repostar, e o create que falha no meio deixa a entrada
gravada pela metade. Esta spec fixa a causa auditada e o
conserto.

## A causa (auditoria de 2026-12-22, comentário 21353 do #92)

1. A migração 10 recriou `syndications` com
   `PRIMARY KEY (entry_id, protocol, external_id)` **e**
   `UNIQUE (protocol, external_id)` — uma cópia externa só pode
   pertencer a uma entrada, globalmente.
2. O `upsert_syndication` declara
   `ON CONFLICT (entry_id, protocol, external_id) DO UPDATE` —
   trata o conflito da PK, não o da UNIQUE. Conflito na UNIQUE
   vira erro de constraint.
3. O soft delete (`delete_entry`) só carimba `deleted_at`: as
   linhas `indie_web` da entrada apagada **ficam** na tabela.
   A leitura de resolução já as ignora
   (`resolve_syndication` filtra `deleted_at IS NULL`), mas a
   escrita continua enxergando a UNIQUE ocupada.
4. Resultado: criar a entrada B declarando as mesmas cópias da
   entrada A apagada viola a UNIQUE → 500 no create e no update
   `add.syndication`. E como o `create_entry` grava a entrada
   (`save_entry`) **antes** do loop de `record_syndication`, sem
   transação cobrindo os dois, a falha deixa a entrada no ar
   sem as cópias — sucesso parcial mudo, o que o #76 já proibia
   em intenção.

Prova viva: repost da entrada do Nemo em 2026-12-22 (create com
as 3 URLs → 500 com a entrada criada; update → 500). A mesma
operação tinha funcionado em 2026-12-21 na entrada antiga,
primeira dona das URLs.

## Decisão 1 — soft delete libera as cópias declaradas

`SqliteStore::delete_entry`, na mesma transação que carimba o
`deleted_at`, remove as linhas de `syndications` da entrada com
protocolo `indie_web` — as cópias **declaradas** (SPEC-028).
Registros de outros protocolos são contabilidade de pipeline
(entregas reais) e ficam, como ficam a linha da entrada e as
reações: auditoria intacta, resolução inalterada (ela já filtra
apagadas).

Consequência registrada: **undelete não restaura as cópias.**
O `restore_entry` só limpa o `deleted_at`; as cópias se
redeclaram via update Micropub (`add.syndication`), que é o
contrato que já existe para declarar cópia em entrada viva.
Nada finge que a cópia voltou sozinha.

Recusadas:

- **Reassumir a linha no conflito da UNIQUE** (o upsert roubar
  a cópia da entrada apagada): mágica silenciosa na porta de
  escrita — quem lê o `record_syndication` não vê a transferência,
  e o erro de conflito some sem deixar rastro. A liberação no
  delete é ato explícito no ato que a causa.
- **Índice parcial só entre entradas vivas**: a UNIQUE é da
  tabela e a vivacidade mora em `entries` — exigiria
  denormalizar ou gatilho, peso desproporcional para o fluxo.

## Decisão 2 — create atômico pela porta combinada

A storage ganha a porta combinada
`save_entry_with_syndications(entry, records)`: **uma
transação** cobrindo `save_entry_tx` e o `upsert_syndication`
de cada registro declarado. Ou grava entrada + todas as cópias,
ou não grava nada.

O `create_entry` (compose) monta os `SyndicationRecord` antes
de gravar e chama a porta combinada — com ou sem cópias
declaradas, um caminho só. O `save_entry` segue sendo a porta
da entrada sozinha (o payload vai sem `syndicated`; a tabela é
a única verdade, SPEC-026 D2) e a doc dele é corrigida: ele
nunca gravou registros a partir da entrada, apesar do que o
comentário antigo dizia.

Recusada: **rollback manual no servidor** (apagar a entrada se
o loop falhar) — ação compensatória não é transação: deixa
janela visível, não desfaz os registros já gravados e espalha a
atomicidade por quem chama, em vez de garanti-la na storage.

## Decisão 3 — migração 12 pros tombstones legados

A Decisão 1 libera na transição vivo→apagado. Mas o banco em
produção já tem tombstones do código antigo — a entrada antiga
do Nemo entre eles — detendo as cópias, e nenhuma transição
nova vai acontecer neles: sem tratar os dados existentes, a
prova viva do aceite (declarar os links na entrada nova)
continuaria falhando depois do deploy. A **migração 12**
estabelece o invariante nos dados que já existem: apaga as
linhas `indie_web` de entradas com `deleted_at`, sem tocar em
registros de pipeline nem em entradas vivas.

E o delete repetido segue no-op sem efeitos (devolve `false`,
não libera nada): limpar legado é papel da migração, não de um
efeito colateral de uma operação que declara não ter feito
nada.

Fora da fatia, registrado: declarar cópia que uma entrada
**viva** já detém segue falhando (a UNIQUE é global de
propósito) — agora falha nomeada e sem gravar nada, nunca
sucesso parcial. Roubar cópia de entrada viva não é fluxo
POSSE legítimo e não entra neste conserto.

## Aceite (testes nascidos vermelhos, prova viva como roteiro)

- Criar A com as 3 URLs reais do caso do Nemo → apagar A
  (soft, via Micropub) → criar B com as mesmas URLs → 201 e
  `q=source` de B com as 3.
- Update `add.syndication` nas mesmas condições (B criado sem
  cópias, A apagada detinha as URLs) → 204 e `q=source` exibe.
- Create com uma URL que força falha no meio do loop (cópia
  detida por entrada viva declarada por último) → erro e
  **nenhuma entrada persiste**, nenhum registro órfão.
- Na storage: `delete_entry` libera só `indie_web` (outro
  protocolo fica) e a porta combinada desfaz tudo no conflito.
- Suíte do workspace verde; mutação restrita ao diff sem
  escapados.
