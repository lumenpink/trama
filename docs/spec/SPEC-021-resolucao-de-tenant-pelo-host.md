# SPEC-021: Resolução de tenant pelo domínio (Host) em todas as rotas

Ticket #52, segunda fatia de implementação do ADR-007
(multiusuário por domínio). A fatia anterior (#51, SPEC-020)
entregou o chão: a raiz de tenants, o layout da pasta por
domínio e a descoberta com fail-fast. Esta fatia entrega **a
resolução**: o processo passa a servir todos os tenants da raiz
de uma vez, e cada requisição é atendida pelo tenant do domínio
que ela nomeia no `Host`. As fatias seguintes são #53 (laços de
fundo iterando tenants) e #54 (CLI de gestão de tenants) — fora
desta, pelos limites abaixo.

## O registro de tenants servidos

Na partida, o servidor monta um **registro** (`TenantRegistry`):
um mapa de domínio → estado completo daquele tenant (`AppState`
com o banco, a mídia, o assinador AP, o painel e o fetcher
daquele domínio). Os componentes nascem uma vez, na partida,
pelos endereços do `Tenant` da SPEC-020 (`open_store()`,
`media_store()`, `secrets_dir()`); a resolução por requisição é
só consulta ao mapa — nenhum banco abre por requisição.

O registro tem dois modos, e o modo é escolha de partida, nunca
de requisição:

- **Condomínio** (`TRAMA_TENANTS_DIR` configurado): um estado por
  domínio descoberto. O `Host` manda; domínio fora do mapa não
  resolve.
- **Um tenant só** (sem `TRAMA_TENANTS_DIR`): o registro guarda o
  estado único construído pelas variáveis de sempre
  (`TRAMA_DB`, `TRAMA_SECRETS_DIR`, `TRAMA_MEDIA_DIR`) e a
  resolução o devolve para qualquer `Host` — o comportamento
  histórico do servidor, bit a bit. É também o modo de todos os
  construtores de roteador que já existiam (`router`,
  `router_with_fetcher`, `router_with_signer`, `router_with_admin`,
  `router_with_media`): a suíte atual roda sobre ele sem mudar.

## A resolução

Um middleware roda antes de todas as rotas (menos `/healthz`,
ver abaixo) e resolve o tenant da requisição:

1. O domínio vem do cabeçalho `Host`; sem ele, da autoridade da
   URI. A normalização é a de comparação de domínio: minúsculas,
   sem a porta e sem ponto final. Domínio é caixa-baixa por
   definição no layout (SPEC-020), então a comparação é exata
   depois de normalizar.
2. No modo condomínio, o domínio normalizado é a chave do mapa.
   Achou: o `Arc<AppState>` daquele tenant entra nas extensões da
   requisição e os handlers o extraem (`Extension`) em vez do
   estado global do roteador — o corpo dos handlers não muda: é o
   mesmo `AppState`, só que **o do tenant resolvido**.
3. Não achou: **404 nomeado** — a resposta nomeia o domínio
   pedido e diz que esta instância não o atende. Nunca cai em
   tenant padrão, nunca serve o conteúdo de outro domínio com
   status de erro: é um 404 próprio, distinguível do 404 de
   página inexistente de um tenant válido.

## O que passa a derivar do tenant

Como cada handler recebe o estado do tenant resolvido, tudo que
hoje deriva do estado passa a derivar do tenant, sem código novo
de tradução:

- **URLs canônicas e feeds**: nascem do perfil do banco do
  tenant (`base_url` dele) — home, páginas, Atom e JSON Feed de
  um domínio não enxergam as entradas do outro.
- **IndieAuth**: o issuer da metadata RFC 8414 é a `base_url` do
  tenant; códigos, consentimento e tokens vivem no banco do
  tenant. Um token emitido por um tenant não autentica em outro:
  o cofre consultado é o do tenant resolvido.
- **Painel e sessões**: a senha é a do banco do tenant e a sessão
  HMAC é assinada pelo segredo do diretório de segredos **dele**
  (`AdminState` por tenant). Cookie de sessão de um domínio não
  valida no outro — nem pela assinatura, nem pela senha.
- **Micropub**: cria, edita e apaga no banco do tenant; o
  `Location` das criações é a URL canônica **daquele** domínio;
  o `media-endpoint` serve a mídia da pasta dele.
- **Webmention**: o alvo é conferido contra a `base_url` do
  tenant resolvido (a conferência já mora no banco dele), e a
  fila processada é a dele.
- **ActivityPub**: WebFinger, actor, outbox, followers e inbox
  são os do tenant — o actor de um domínio não é servível pelo
  Host do outro, e a assinatura de saída usa a chave do segredo
  do tenant resolvido.
- **Mídia**: `/media/{arquivo}` resolve no `MediaStore` do
  tenant; o arquivo de um domínio é 404 no outro.

## `/healthz` é do processo

`GET /healthz` **não** passa pela resolução: responde pelo
processo (200 `ok`), qualquer que seja o `Host` — inclusive um
domínio desconhecido. Quem vigia o processo (deploy, health
check) não precisa saber o nome de nenhum tenant. O estado
operacional **por tenant** continua onde já estava: a página de
saúde do painel (`/admin/health`), agora resolvida por Host como
todas as rotas do painel — cada domínio vê a própria fila, sem
painel novo.

## Fronteiras desta fatia

- **Laços de fundo são o #53.** O worker periódico do `main`
  (30s: webmention + entrega AP) continua existindo para **um**
  tenant só: o escolhido por `TRAMA_TENANT`/`--tenant`, ou o
  único da raiz. Com vários tenants e nenhuma escolha, o laço
  periódico não sobe (aviso na partida) — os workers disparados
  por requisição (`spawn_worker`) já nascem certos, porque
  recebem o estado do tenant resolvido. Iterar os tenants no
  laço é o #53, sem fila nova nem escalonador (ADR-007, decisão
  7).
- **Comandos de uma vez da CLI** (`--send-webmentions`,
  `--deliver-ap`, `--process-*`, `--upload-media`) continuam
  mirando um tenant só, pela seleção que a SPEC-020 definiu
  (`select_tenant`): são operações da operadora sobre um
  domínio nomeado, não rotas.
- **Nenhuma rota nova**, nenhum painel novo, nenhuma mudança de
  formato de página ou de protocolo: a mesma superfície, resolvida
  por domínio.
- O `TRAMA_TENANT` deixa de escolher "o tenant servido" (todos
  são servidos) e passa a nomear só o tenant dos laços/comandos
  acima. Sem raiz de tenants, `TRAMA_TENANT` segue sendo erro,
  como na SPEC-020.

## Aceite

- Dois tenants de fixture servidos pelo mesmo processo: posts,
  painéis e atores não se misturam (teste de isolamento cruzado).
- Requisição com Host desconhecido = 404 nomeado.
- A suíte atual passa a rodar parametrizada por um tenant único
  sem mudar o comportamento.
