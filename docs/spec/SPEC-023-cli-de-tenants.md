# SPEC-023: Criar e operar tenants pela CLI de identidade

Ticket #54, quarta e última fatia de implementação do ADR-007
(multiusuário por domínio). As fatias anteriores entregaram o
chão (#51, SPEC-020: layout da pasta por domínio), a resolução
por Host (#52, SPEC-021: o processo serve todos os tenants da
raiz) e os laços de fundo iterando os tenants (#53, SPEC-022).
Falta a porta de entrada do condomínio: **criar** um tenant e
**operar** a identidade de cada um pela CLI que já existe —
sem ferramenta nova paralela (fronteira anti-overengineering
do ADR-007, decisão 7).

## O ponto de partida

A CLI `trama-identity` (setup, rotate-key, password-change,
password-reset, token-create/list/revoke) nasceu de um domínio só: mira o alvo
único nomeado por `TRAMA_DB` + `TRAMA_SECRETS_DIR`, com handle,
base_url e senha por ambiente — segredo nunca em argumento. O
servidor, desde a SPEC-020, já sabe mirar um tenant da raiz
(`TRAMA_TENANTS_DIR`/`--tenants-dir` +
`TRAMA_TENANT`/`--tenant`) nos comandos de uma vez. A CLI de
identidade, não: não há como nascer um tenant (a pasta é
montada à mão, como a fixture dos testes faz) nem como rodar
um `token-create` “no tenant da Blau” sem apontar os caminhos
da pasta um a um.

## A criação: `tenant-create <domínio>`

Novo comando da CLI, no mesmo binário e no mesmo fluxo de
segredos de sempre:

```sh
export TRAMA_TENANTS_DIR=/srv/trama/tenants
export TRAMA_HANDLE=blau
export TRAMA_DISPLAY_NAME="Blau"     # opcional
export TRAMA_PASSWORD=...            # opcional; sem ela, a
                                     # senha nasce depois, pelo
                                     # fluxo de sempre
trama-identity tenant-create blau.2lp.in
```

O que ele materializa, no layout da SPEC-020:

1. A raiz, se ainda não existe (criar o primeiro tenant é o
   bootstrap do condomínio), e a pasta `<raiz>/<domínio>/`.
2. `media/` e `secrets/` — segredos com `0700` pela mesma
   garantia fechada do `setup` (`ensure_secrets_dir`: afrouxar
   a permissão depois é falha, não ajuste).
3. `tenant.toml` com `handle`, `display_name` (quando dado) e
   a trava `domain = "<domínio>"` — tenant criado pela CLI já
   nasce travado contra cópia de pasta esquecida.
4. `trama.db` aberto pelo caminho de sempre (abrir é
   criar + migrar) e o **`setup` de identidade existente**
   rodado dentro da pasta: chaves ActivityPub geradas, segredo
   de sessão criado, perfil gravado com `base_url =
   https://<domínio>` (derivada do domínio — no condomínio o
   domínio é a identidade, ADR-007) e a senha inicial, quando
   `TRAMA_PASSWORD` está presente, pelo mesmo mecanismo de
   sempre. A senha nunca aparece em argumento, log ou arquivo
   fora desse mecanismo.

Regras de falha, todas nomeadas:

- Domínio inválido (a mesma regra da SPEC-020: rótulos de
  letras/dígitos/hífen separados por ponto, ao menos um ponto)
  é recusado antes de tocar o disco.
- Pasta do tenant já existente é recusa nomeada — a CLI não
  adota nem sobrescreve um tenant que já nasceu; reparo de um
  tenant existente é rodar os comandos de operação nele.
- Se qualquer passo depois da criação da pasta falha, a pasta
  criada é removida: não sobra tenant pela metade que a
  descoberta da partida derrubaria sem dizer de quem é a culpa.

A função de criação mora na biblioteca `trama-identity`
(`create_tenant`), não no `main` da CLI: é “materializar a
pasta + rodar o setup”, e a biblioteca é onde o setup já vive.
A CLI é a casca fina de sempre. (A descoberta completa, com
validação de todos os tenants, continua sendo do servidor —
SPEC-020; a direção das dependências não inverte: quem
consome a identidade é o servidor, não o contrário. O contrato
compartilhado é o **formato** do layout, especificado na
SPEC-020, não uma função.)

## A operação: os comandos de sempre, mirando um tenant

Com `TRAMA_TENANTS_DIR` (ou `--tenants-dir`) configurada, os
comandos existentes — `setup`, `rotate-key`,
`password-change`, `password-reset`, `token-create`, `token-list`,
`token-revoke` — miram o tenant escolhido por
`TRAMA_TENANT`/`--tenant`, com a semântica de seleção da
SPEC-020:

- Nome dado: o tenant é `<raiz>/<domínio>/`; banco e segredos
  são os da pasta dele. Nome que não existe na raiz é **erro
  nomeado**, listando os domínios disponíveis.
- Sem nome e um tenant só na raiz: é ele.
- Sem nome e vários: recusa nomeada listando os domínios —
  operar “no primeiro” em silêncio seria operar na pessoa
  errada.

As opções globais `--tenants-dir`/`--tenant` vêm **antes** do
comando e têm precedência sobre o ambiente, como no servidor.
Os desencontros são os mesmos erros nomeados do servidor:

- `TRAMA_TENANTS_DIR` combinada com `TRAMA_DB` ou
  `TRAMA_SECRETS_DIR` é configuração ambígua — nunca
  precedência silenciosa.
- `TRAMA_TENANT`/`--tenant` sem raiz de tenants é erro.
- `tenant-create` sem raiz de tenants é erro nomeado: criar
  tenant é ato do modo condomínio.

No modo tenant, o `setup` deriva o que o layout já sabe:
`base_url` é `https://<domínio>` quando `TRAMA_BASE_URL` não
está definida, e o `handle` é o do `tenant.toml` quando
`TRAMA_HANDLE` não está definida (ambiente explícito sempre
vence o derivado). Sem raiz configurada, nada muda: o modo de
um domínio só é o histórico, intocado.

Isolamento é consequência do endereço: cada comando abre o
banco e os segredos **da pasta do tenant escolhido** — token
criado num tenant não existe no banco do outro, revogação
idem, rotação de chave idem. Não há código de isolamento novo:
há um alvo só por execução, como sempre houve.

## O reset de senha: `password-reset` (ticket #98)

Os comandos de senha formam uma escada, e cada degrau tem a
sua exigência:

- `setup` grava a senha inicial — e recusa se já houver uma.
- `password-change` troca exigindo a atual (`TRAMA_PASSWORD` é
  a atual, `TRAMA_NEW_PASSWORD` é a nova).
- `password-reset` redefine **sem** exigir a atual: é o caminho
  de recuperação quando a senha se perdeu. Sem ele, quem perde
  a senha da operadora fica sem caminho suportado pra voltar ao
  painel — mexer na `operator_auth` na mão não é mecanismo.

O reset lê a senha nova de `TRAMA_PASSWORD` — o canal de
sempre, nunca argumento, nunca log — e vale o mínimo de sempre
(`MIN_PASSWORD_LEN`, 12 caracteres). Funciona com ou sem senha
prévia: cobre a operadora que perdeu a senha e o tenant que
nasceu sem `operator_auth`. Cada reset grava o evento de
identidade próprio `password_reset` na trilha do tenant, pra
auditoria distinguir reset de setup e de troca.

Recusas nomeadas, antes de tocar o banco: `TRAMA_PASSWORD`
ausente e senha curta demais. O alvo é o de sempre — o tenant
da raiz ou o `TRAMA_DB` — resolvido pelo mesmo mecanismo dos
outros comandos; não há caminho por fora.

Uso pretendido, na instância em contêiner:

```sh
docker exec -e TRAMA_PASSWORD <contêiner> \
    trama-identity --tenant blau.2lp.in password-reset
```

## Adoção do layout pela instância atual

A instância de um domínio só (a de produção hoje) adota o
layout **sem migrar dados**: os arquivos que ela já tem são os
arquivos do tenant — é mover, não converter. O caminho fica
documentado no `docs/OPERACAO.md` (seção da raiz de tenants):

1. Parar o processo.
2. Criar a raiz e a pasta `tenants/<domínio>/` dentro dela.
3. Mover o `trama.db`, a pasta `media/` e a pasta `secrets/`
   atuais para dentro da pasta do domínio.
4. Escrever o `tenant.toml` com o `handle` da identidade (e a
   trava `domain`, recomendada).
5. Apontar `TRAMA_TENANTS_DIR` para a raiz (e aposentar
   `TRAMA_DB`/`TRAMA_SECRETS_DIR` daquele serviço).
6. Subir o processo: a descoberta valida o tenant na partida.

A execução em produção é processo da Lumen, pela infra dela;
aqui entregamos o mecanismo (a mesma descoberta que já valida
o layout) e a documentação. O mecanismo é coberto por teste
com fixture: uma “instalação antiga” montada em pasta
temporária é movida para o layout e descoberta servindo.

## Fora de escopo

- Nenhuma ferramenta nova: é a CLI de identidade de sempre,
  com um comando a mais e um modo de alvo a mais.
- Nenhuma mudança no formato do layout (SPEC-020), na
  descoberta (idem), na resolução por Host (SPEC-021) ou nos
  laços (SPEC-022).
- Remover tenant, renomear domínio e migrar tenant entre
  raízes não são comandos: são operações de pasta, e a pasta
  é a unidade portável (ADR-007, decisão 3).
- A execução da adoção em produção (mover os arquivos da
  instância atual) é da Lumen, não desta fatia.

## Aceite

- `tenant-create` materializa o layout completo e válido:
  descoberta do servidor encontra o tenant, e o processo
  servindo a raiz responde no domínio dele com h-card e ator
  próprios (handle, nome e chave daquele tenant).
- `token-create` num tenant não aparece no `token-list` do
  outro, e revogar no outro não revoga nele.
- Tenant inexistente nomeado = erro que o nomeia e lista os
  disponíveis; configurações ambíguas = os erros nomeados de
  sempre.
- Adoção documentada no OPERACAO e mecanismo coberto por
  teste de fixture, sem tocar em produção.
