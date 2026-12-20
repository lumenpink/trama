# SPEC-026: Trama consome o modelo do crate Tekó, com pin exato

Ticket #71, espelho no Trama do plano de extração registrado no repo
`lumen/teko`. As decisões são as do grill de desenho de 2026-12-19
(registro `REGISTRO-DECISOES-TEKO-MUIRAQUITA-2026-12-19.md`): o modelo
de mensagem universal (UniversalEntry + UniversalReaction) vive no
crate dedicado **Tekó** (Apache-2.0), extraído do `trama-core` com as
podas D2/D3 e os acréscimos D5 (teko#2, #3, #4). O crate foi publicado
no registro da Gambi como `teko 0.1.0-dev.1` (teko#5). Esta fatia faz o
Trama consumir o artefato publicado — nada de path local nem de cópia
do modelo.

Cláusulas pétreas que regem a fatia: (1) modelo interno único,
protocolos só na borda; (2) sem campos ignoráveis — fato sobre a
entrada × estado do processo.

## O que muda no `trama-core`

O `trama-core` vira **casca fina** sobre o Tekó:

- `model.rs`, `reaction.rs`, `validator.rs` e `error.rs` deixam de
  existir como definição local: os módulos passam a ser re-exportados
  do `teko` (`pub use teko::model;` etc.), e os tipos seguem acessíveis
  pelos caminhos de sempre (`trama_core::UniversalEntry`,
  `trama_core::model::Protocol`, `trama_core::EntryValidator`).
- Dependência com **pin exato**: `teko = { version = "=0.1.0-dev.1",
  registry = "gambi" }`. O modelo é contrato; contrato não flutua.
- Ficam no Trama, por decisão:
  - `ports.rs` — contratos do servidor (não é modelo).
  - `SyndicationRecord` e `SyndicationStatus` — contabilidade do
    pipeline de sindicação (D2), em módulo próprio (`syndication.rs`),
    re-exportados na raiz como hoje.
  - A lista concreta de slugs reservados do servidor — vira a constante
    pública `trama_core::RESERVED_SLUGS` e é **fornecida como
    parâmetro** ao validador do Tekó (D3, validador burro):
    `EntryValidator::validate(&entry, RESERVED_SLUGS)`.

## O campo que sai da entrada (D2)

O `UniversalEntry` do Tekó não tem `syndications: Vec<SyndicationRecord>`:
tem `syndicated: Vec<String>` — as URLs onde a entrada foi sindicada,
fato público da entrada. Consequências no servidor:

- **Storage (`trama-storage-sqlite`).** A tabela `syndications` segue
  sendo a única verdade dos registros. Ao gravar, o payload JSON da
  entrada vai com `syndicated` esvaziado (como já ia com `syndications`
  esvaziado) e os registros **não** são mais escritos a partir da
  entrada: quem grava registro usa a porta que já existe,
  `record_syndication`. Ao ler, `syndicated` é **derivado** dos
  registros com status `Published`: `public_url` quando presente,
  senão o `external_id` quando for URL http(s) — a mesma seleção que a
  renderização já fazia. Payloads antigos gravados com o campo
  `syndications` continuam legíveis (o campo desconhecido é ignorado
  na leitura e os registros moram na tabela).
- **Renderização (`trama-adapter-indieweb`).** O bloco "Publicado
  também em" rotula cada link pelo protocolo do registro — e rótulo de
  protocolo é dado do registro, não da entrada. As funções de
  renderização passam a receber os registros explicitamente:
  `render_entry_fragment` e `render_entry_page` ganham o parâmetro
  `syndications: &[SyndicationRecord]`, e `render_home` recebe os
  pares `(UniversalEntry, Vec<SyndicationRecord>)`. O HTML emitido não
  muda.
- **Leitura de registros.** O `SqliteStore` ganha `syndications_of`,
  ao lado de `record_syndication`, para os handlers alimentarem a
  renderização.

## Validador parametrizado (D3)

Os quatro pontos de validação do servidor (`compose`, `admin` ×2,
`micropub`) passam a chamar `EntryValidator::validate(&entry,
RESERVED_SLUGS)`. A lista é a mesma de hoje, palavra por palavra — o
que muda é onde ela mora: sai de dentro do validador (que agora é do
Tekó e não embute lista nenhuma) e vira dado do servidor, passado na
chamada.

## Conformidade

A suíte do `trama-core` ganha o teste de conformidade do consumidor,
na forma que a documentação de publicação do Tekó prescreve:
`teko::contract::check()` contra a versão fixada, mais a prova da
parametrização D3 com a lista do servidor (slug reservado cai com a
lista, passa sem ela).

## Aceite

Workspace compilando e suíte verde consumindo o `teko` publicado, com
pin exato no manifesto; nenhum tipo do modelo universal definido
localmente no `trama-core`; CI verde no head exato do PR, merge pela
forja; comportamento observável do servidor inalterado.
