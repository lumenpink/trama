# SPEC-028: Micropub — escrita da propriedade `syndication`

Ticket #76, achado da prova viva de 2026-12-20 (tenant
blau.2lp.in, caso de teste do #73): a criação via Micropub com
`properties.syndication` (as URLs das cópias do post do Nemo no
Instagram, Threads e Facebook) devolve `201` e cria a entrada —
mas a propriedade some: o `q=source` devolve a entrada sem ela e
a página não renderiza nenhum `u-syndication`. A leitura existe
inteira (tabela `syndications`, derivação do `syndicated`,
renderização); a **escrita** pela porta Micropub nunca foi
ligada.

## Causa

- `draft_from_json`/`draft_from_form` (`crates/trama-server/src/
  micropub.rs`) nunca leem a propriedade `syndication`, e o
  `EntryDraft` (`crates/trama-server/src/compose.rs`) não tem o
  campo: `create_entry` monta a entrada com `syndicated:
  Vec::new()` e nada chama `record_syndication`.
- Mesmo que o campo chegasse à entrada, o storage não o
  persistiria: pelo desenho da SPEC-026 (D2), a tabela
  `syndications` é a única verdade e o `save_entry` esvazia o
  `syndicated` do payload — registros só nascem pela porta
  `record_syndication`.
- E a tabela, hoje, não comporta as cópias declaradas: a chave
  primária é `(entry_id, protocol)` — **uma** cópia por
  protocolo. As três URLs do caso de teste são três cópias
  distintas sob o mesmo protocolo. (A SPEC-006 já previa vários
  registros por entrada — os chunks de um fio — sob esta mesma
  chave: o desencontro é anterior a este ticket.)

## Contrato

### Criação (JSON e form-encoded)

- `properties.syndication` (JSON) e `syndication[]`/`syndication`
  repetido (form) são lidos para o rascunho, como as demais
  propriedades de lista da criação.
- Cada URL declarada vira um `SyndicationRecord` da entrada:
  `protocol = indie_web`, `external_id = public_url =` a URL,
  `status = published`, gravado pela porta `record_syndication`
  logo após a gravação da entrada, no caminho único de criação
  (`create_entry`). URL repetida no mesmo pedido é declarada uma
  vez só (ordem preservada).
- URL que não é http(s) absoluta é **erro nomeado**
  (`invalid_request` no Micropub, com a mensagem do validador do
  core, que já valida `syndicated`): a criação não acontece.
  Descarte silencioso, nunca — nem da propriedade inteira, nem
  de um valor.
- Falha ao gravar um registro é falha da criação (erro de
  storage nomeado), nunca sucesso parcial mudo.

### Update (`action=update`)

- `syndication` entra no vocabulário editável do update. As
  operações governam **as cópias declaradas** — os registros
  `indie_web` gravados por esta porta. Registros de pipeline
  (outros protocolos) não são declaração da autora via Micropub
  e o update não os toca; eles seguem aparecendo na lista
  derivada da entrada.
- `replace[syndication]`: o conjunto declarado passa a ser
  exatamente o dos valores. `add[syndication]`: anexa sem
  duplicar, como `category`. `delete[syndication]` com valores
  remove aqueles; sem valores, esvazia o conjunto declarado.
- Valor inválido (não http(s) absoluto) em qualquer operação é
  erro nomeado e o update não acontece.
- A sincronização com a tabela acontece depois da gravação da
  entrada: saem os registros declarados que não estão mais no
  conjunto, entram os novos. Sem operação sobre `syndication`,
  nenhum registro muda.

### Leitura

- `q=source` passa a emitir `syndication` com a lista derivada
  da entrada (todas as cópias publicadas, de qualquer
  protocolo), quando não vazia — o round-trip completo da
  propriedade. A ordem da lista derivada é a da leitura dos
  registros: por protocolo, e dentro do protocolo pela ordem de
  gravação.
- A renderização não muda: ela já lê os registros.

### Schema

- Migração nova (a próxima da lista, sem editar as aplicadas)
  recria `syndications` com chave primária
  `(entry_id, protocol, external_id)`, copiando os dados, e
  mantém a unicidade `(protocol, external_id)` e o índice por
  `external_cid`. O `upsert_syndication` passa a conflitar na
  nova chave. Recriar tabela copiando é o precedente das
  migrações 3/6/7.
- Efeito colateral assumido: regravar um protocolo com
  `external_id` novo não substitui mais o registro antigo — cria
  outro. Hoje nenhum caminho de produção grava registros (a
  porta só é exercida em teste), e o comportamento novo é o que
  a SPEC-006 já assumia para os chunks.

## Decisões recusadas

- **Guardar as URLs declaradas no payload da entrada** (ou em
  `extensions`): criaria a segunda verdade que a SPEC-026
  eliminou — `syndicated` derivado passaria a ter duas fontes.
- **Um registro só, com as URLs concatenadas**: quebra a
  resolução por `(protocol, external_id)`, o rótulo por
  protocolo da renderização e a derivação URL a URL.
- **Recusar `syndication` no create com erro** até o pipeline
  existir: a propriedade é fato declarado pela autora (POSSE
  retroativo, o caso do #73), não promessa de sindicação futura
  — `syndicate-to` é a intenção, e essa segue fora desta fatia.

## Aceite

- Teste de integração novo que submete o create **como um
  cliente real** (JSON Micropub completo com `syndication`,
  token IndieAuth com escopo): confere o `q=source` com a
  propriedade e o HTML da página da entrada com os links
  `u-syndication`. Vermelho antes da correção, verde depois.
- Create com URL inválida na lista: erro nomeado e nenhuma
  entrada criada.
- Update: `add`/`replace`/`delete` sobre `syndication`
  refletidos no `q=source` e na página; registro de outro
  protocolo presente na entrada não é tocado pelo update.
- A suíte existente (micropub, micropub_update, storage) segue
  verde, incluindo a migração nova sobre banco já populado.

## Fora de escopo

- `syndicate-to` (intenção de sindicar a partir daqui) e
  qualquer disparo de sindicação: esta fatia só registra o fato
  declarado.
- Deploy e a aplicação retroativa dos três links na entrada
  viva do Nemo: deploy é processo próprio (tulipa-infra) e a
  entrada viva é o aceite final do #73, depois do deploy.
