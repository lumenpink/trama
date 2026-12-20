# SPEC-027: IndieAuth — escopos do consentimento dentro do formulário

Ticket #74, achado da prova viva de 2026-12-20 (tenant
blau.2lp.in, caso de teste do #73): o fluxo IndieAuth completo com
escopos pedidos (`post:write`, `media:upload`) mostra a tela de
consentimento com as caixas marcadas, a operadora aprova e o código
é emitido — mas a troca no token endpoint devolve só `{"me": ...}`,
sem `access_token`. O grant nasce sempre com `scopes` vazio. A
autorização (SPEC-013) e o token endpoint (SPEC-014) estão
corretos; o defeito está na página de consentimento.

## Causa

Em `consent_page` (`crates/trama-server/src/indieauth.rs`), o bloco
de escopos (`{scope_block}`, que contém os
`<input type="checkbox" name="scope" ...>`) é interpolado no corpo
da página **antes** da tag `<form method="post" ...>`. Controle
fora do formulário não é enviado no submit — em navegador nenhum.
Sem chaves `scope` no corpo, `authorize_submit` calcula
`granted = ∅` e `issue_auth_code` grava o código sem escopos; o
token endpoint, vendo um grant sem escopo, responde só o `me`
(ramo de identidade, comportamento correto dele).

A suíte não pegava porque o teste de consentimento monta o corpo
do POST à mão, já incluindo as chaves `scope`: ele exercita o
handler, não o formulário renderizado.

## Contrato

A página de consentimento se define pelo que um navegador envia a
partir do HTML renderizado:

- Todo controle submetível da página — caixas de escopo incluídas —
  vive **dentro** do `<form method="post">` de decisão. Nada que a
  operadora marque na tela pode ficar fora do formulário.
- O resto da página não muda: mesmos textos, mesmos campos ocultos,
  mesmos botões, mesma ordem visual.

## Correção

Mover o `{scope_block}` para dentro do `<form>`, logo após a
abertura dele, mantendo o restante da página igual. Nenhuma mudança
no handler, na primitiva de emissão/resgate de código nem no token
endpoint.

## Aceite

- Teste de integração novo que submete o formulário **como
  renderizado**: GET na página de consentimento com sessão, extrai
  do HTML apenas os campos que um navegador enviaria a partir do
  `<form>` (ocultos + caixas marcadas que estejam dentro dele, com
  a decisão `approve`) e faz o POST; o código resgatado carrega os
  escopos consentidos. Vermelho antes da correção, verde depois.
- A suíte IndieAuth existente (authorize, token, verify, api,
  micropub) segue verde.

## Fora de escopo

- Nenhuma mudança de comportamento no fluxo de identidade (sem
  escopos pedidos): a página segue sem caixas e o token endpoint
  segue respondendo só o `me`.
- A publicação que este conserto destrava (réplica via Micropub no
  tenant blau.2lp.in) é do #73, não desta fatia.
