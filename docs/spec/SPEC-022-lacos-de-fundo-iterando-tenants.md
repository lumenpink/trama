# SPEC-022: Laços de fundo iterando os tenants

Ticket #53, terceira fatia de implementação do ADR-007
(multiusuário por domínio). As fatias anteriores entregaram o
chão (#51, SPEC-020: layout da pasta por domínio) e a resolução
por Host (#52, SPEC-021: o processo serve todos os tenants da
raiz, cada requisição resolvida pelo domínio). Falta a #54 (CLI
de gestão de tenants) — fora desta, pelos limites abaixo.

## O ponto de partida

O laço periódico do `main` (a cada 30s: processamento de
webmention — verificação de entrada e retry de saída — e
entrega ActivityPub assinada) nasceu de um tenant só. No modo
condomínio ele continuou assim, de propósito (fronteira da
SPEC-021): processa as filas do tenant escolhido por
`TRAMA_TENANT`/`--tenant`, ou do único da raiz; com vários
tenants e nenhuma escolha, **não sobe**, com aviso na partida.
Os workers disparados por requisição já nascem certos, porque
recebem o estado do tenant resolvido. O que falta é o laço.

## A mudança

No modo condomínio, o laço periódico passa a **iterar todos os
tenants do registro, um de cada vez**, na ordem dos domínios. Por
tenant, a passagem é exatamente a de hoje, com os mesmos donos
de claim:

1. `process_due` (webmention, dono `webmention-worker`);
2. `process_ap_due` (entrega ActivityPub, dono `ap-worker`) —
   só quando o tenant tem assinador carregado dos segredos
   dele, como hoje: sem chave, a entrega espera, anônima ela
   não sai.

Nenhum processador muda: as filas são as que já vivem no banco
de cada tenant (claim/lease e retry existentes), e o laço é o
mesmo intervalo de 30s. A passagem do ciclo é uma função da
biblioteca (`process_queues_cycle`, módulo `workers`): recebe
as partes de fila de cada tenant (domínio, banco, assinador), o
fetcher e o instante, e devolve **um resultado por tenant, na
ordem** — o `main` só a chama a cada ciclo e registra as falhas.

## Falha de um tenant: registrada com o domínio, e segue

Os processadores devolvem desfechos por item, não `Result`: um
erro de claim dentro deles vira ciclo vazio, em silêncio — no
mundo de um tenant só, isso era o comportamento histórico. No
condomínio, silêncio não basta: uma fila quebrada num domínio
não pode parecer “sem itens” para sempre, nem derrubar a
passagem dos outros.

Por isso cada passagem começa consultando a saúde da própria
fila (`queue_counts`, a mesma consulta que a página de saúde do
painel já usa):

- Consulta falhou: a passagem daquele tenant é registrada como
  **falha com domínio e motivo**, e a iteração segue para o
  próximo tenant no mesmo ciclo. O `main` imprime a falha
  nomeando o domínio, no estilo dos avisos de partida.
- Consulta ok: processa como hoje; os desfechos por item ficam
  nas linhas da fila, como sempre ficaram.

Nenhuma fila nova nasce daqui: é uma consulta existente por
tenant por ciclo, não uma estrutura.

## `TRAMA_TENANT` no modo servidor

Com o laço cobrindo todos os tenants, `TRAMA_TENANT`/`--tenant`
deixa de escolher “o tenant do laço” e passa a nomear só o
tenant dos comandos de uma vez (o papel que a SPEC-020 lhe deu).
No modo servidor, um nome explícito continua validado na
partida — tenant inexistente é erro nomeado, fail-fast como
sempre — mas um nome válido não restringe o laço: todos os
domínios são processados. O aviso “laço desligado” some: com
raiz de tenants, o laço sempre sobe.

## Fronteiras desta fatia

- **Um tenant só, sem raiz: intocado.** O laço do caminho
  histórico do `main` é o de sempre, bit a bit; esta fatia só
  muda o modo condomínio. Condomínio com um tenant só itera
  esse tenant, com o mesmo processamento.
- **Fronteira anti-overengineering do ADR-007 (decisão 7)
  integral:** nenhuma fila nova, nenhum escalonador, nenhum
  pool de workers, nenhum paralelismo entre tenants. Iteração
  sequencial simples sobre o que existe; qualquer estrutura
  nova precisa de problema real observado, não de antecipação.
- **Comandos de uma vez da CLI** (`--process-webmentions`,
  `--process-ap` etc.) continuam mirando um tenant só, pela
  seleção da SPEC-020: são operações da operadora sobre um
  domínio nomeado, não laços.
- Nenhuma rota, página ou protocolo muda: é só o laço de fundo
  alcançando os domínios que o processo já serve.

## Aceite

- Com dois tenants com itens pendentes, um ciclo processa os
  dois.
- Falha induzida num tenant não bloqueia o outro e fica
  registrada com o domínio.
- Nenhuma estrutura de fila nova criada (critério verificável
  no diff).
