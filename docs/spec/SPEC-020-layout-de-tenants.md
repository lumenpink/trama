# SPEC-020: Layout de tenants — uma pasta por domínio

Ticket #51, primeira fatia de implementação do ADR-007
(multiusuário por domínio). As fatias seguintes são #52
(resolução de tenant pelo Host nas rotas), #53 (laços de fundo
iterando tenants) e #54 (CLI de gestão de tenants). Esta fatia
entrega **o chão**: a raiz de tenants, o formato da pasta de cada
domínio, a descoberta com fail-fast na partida e o endereçamento
dos componentes por tenant. O comportamento das rotas **não
muda**: sem resolução por Host (isso é o #52), o processo segue
servindo um tenant só — agora carregado a partir do layout
quando a raiz está configurada.

## O layout

```text
<raiz>/
  <domínio>/
    tenant.toml   (configuração do domínio)
    trama.db      (SQLite só deste domínio)
    media/        (mídia só deste domínio)
    secrets/      (chaves e segredos deste domínio, 0700)
```

A raiz é configurável por `TRAMA_TENANTS_DIR` ou `--tenants-dir`.
O nome da pasta **é** o domínio — fonte única; não há campo de
domínio obrigatório no `tenant.toml` (ver abaixo).

## `tenant.toml` — formato mínimo

```toml
handle = "lumen"              # obrigatório, não vazio
display_name = "Lumen"        # opcional
domain = "trama.2lp.in"       # opcional; se presente, tem de
                              # ser igual ao nome da pasta
```

- `handle` é o único campo obrigatório: é a identidade curta do
  domínio, a mesma que o setup de identidade grava no perfil.
- `display_name` é opcional; sem ele, quem exibe usa o do perfil
  do banco, como hoje.
- `domain` é opcional e redundante por desenho: serve de trava.
  Se alguém copiar a pasta de um tenant para outro nome e
  esquecer de ajustar, a partida recusa com erro nomeado em vez
  de servir o domínio errado com os segredos de outro.
- Campo desconhecido é erro de parse (`deny_unknown_fields`):
  erro de digitação em configuração não passa em silêncio
  (parse, don't validate; fail-fast anti-legado da GOST).

## Descoberta na partida

`trama_server::tenant::discover_tenants(raiz)` varre a raiz e
devolve os tenants válidos, ordenados pelo domínio:

- A raiz precisa existir e ser diretório; senão, erro nomeado.
- Arquivos soltos na raiz são ignorados (não são candidatos a
  tenant); **toda pasta** na raiz é um candidato e precisa ser um
  tenant completo e válido.
- Nome de pasta precisa ser um domínio válido (rótulos de
  letras/dígitos/hífen separados por ponto, ao menos um ponto,
  sem rótulo vazio nem começando/terminando em hífen); nome
  inválido é erro nomeado, não pasta pulada.
- Cada candidato é validado por inteiro: `tenant.toml` presente
  e legível, `handle` presente e não vazio, `domain` (se
  declarado) igual ao nome da pasta, `trama.db` presente como
  arquivo, `media/` presente como diretório, `secrets/`
  presente como diretório. Qualquer falta é erro nomeado com o
  caminho da pasta e o problema — **nenhum tenant é ignorado em
  silêncio** e a partida não segue com metade da casa.
- Raiz sem nenhum tenant é erro nomeado (configuração vazia não
  é um modo válido de subir).

O erro é um tipo próprio, `TenantError`, cuja mensagem carrega
sempre o caminho envolvido e o motivo. Nada de `Option`
silencioso nem de fallback para o modo legado quando a raiz foi
explicitamente configurada e está quebrada.

## O tenant como endereço dos componentes

`Tenant` é o valor que endereça os componentes de um domínio:

- `db_path()` → `<pasta>/trama.db`
- `media_dir()` → `<pasta>/media`
- `secrets_dir()` → `<pasta>/secrets`
- `open_store()` abre o `SqliteStore` do tenant
- `media_store()` monta o `MediaStore` do tenant

É essa a superfície que o #52 consome para resolver o tenant da
requisição e que o #54 usa para criar tenants novos. Nenhum
componente novo nasce aqui: storage, mídia e identidade seguem
os mesmos de sempre, só passam a ser abertos **por tenant**.

## Seleção do tenant servido (enquanto o #52 não chega)

Sem resolução por Host, o processo serve um tenant só. Com a
raiz configurada:

- `TRAMA_TENANT` ou `--tenant <domínio>` escolhe o tenant
  servido; domínio inexistente na raiz é erro nomeado.
- Sem escolha explícita: havendo exatamente um tenant, é ele;
  havendo mais de um, a partida recusa com erro nomeado listando
  os domínios — servir “o primeiro” em silêncio seria escolher
  pela operadora. (Quando o #52 pousar, esta seleção deixa de
  existir: cada requisição resolve o seu.)
- Todos os tenants da raiz são **validados** na partida, mesmo
  os não servidos: condomínio com um apartamento quebrado não
  sobe.

## Compatibilidade com o modo atual

Sem `TRAMA_TENANTS_DIR`, nada muda: `TRAMA_DB`,
`TRAMA_SECRETS_DIR`, `TRAMA_MEDIA_DIR` e os argumentos
correspondentes funcionam exatamente como hoje — é o modo da
instalação atual em produção.

Os dois modos são excludentes na mesma partida: raiz de tenants
combinada com `TRAMA_DB`/`--db` ou
`TRAMA_SECRETS_DIR`/`--secrets-dir` é erro nomeado de
configuração ambígua (a operadora diz uma coisa só).
`TRAMA_MEDIA_DIR`/`--media-dir` continua sendo o que sempre foi
— um sobrescrita pontual do diretório de mídia — e vale nos dois
modos.

Uma instalação de um domínio só adota o layout sem migração de
dados: criar a raiz, mover a pasta do domínio para dentro dela
com `trama.db`, `media/` e `secrets/` nos lugares do layout,
escrever o `tenant.toml` e apontar `TRAMA_TENANTS_DIR`. O
`docs/OPERACAO.md` documenta os dois modos.

## Fora de escopo

- Resolução de tenant pelo Host e qualquer mudança em rota
  (#52).
- Laços de fundo iterando tenants (#53) — o worker segue
  processando as filas do tenant servido, como hoje.
- Criar tenants por CLI (#54) — aqui a pasta nasce à mão ou por
  cópia, como o OPERACAO documenta.
- Nenhuma fila nova, nenhum escalonador (fronteira do ADR-007).
