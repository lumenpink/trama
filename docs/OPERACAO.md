# Operação do Trama 0.1.0

Guia curto para subir e manter uma instância. O Trama é um binário único
por função: `trama-identity` faz o bootstrap da identidade e
`trama-server` serve tudo. Banco SQLite próprio, mídia em diretório ao
lado do banco, segredos em diretório separado. Sem serviços auxiliares
obrigatórios.

## 1. Preparar

```sh
cargo build --release
mkdir -p /srv/trama/secrets
```

Os binários ficam em `target/release/trama-identity` e
`target/release/trama-server`.

## 2. Criar a identidade (uma vez)

```sh
export TRAMA_DB=/srv/trama/trama.db
export TRAMA_SECRETS_DIR=/srv/trama/secrets
export TRAMA_HANDLE=lumen
export TRAMA_BASE_URL=https://lumen.pink
export TRAMA_DISPLAY_NAME="Lumen"
export TRAMA_PASSWORD='<senha forte, 12+ caracteres>'
trama-identity setup
```

O setup é idempotente: rodar de novo não sobrescreve a identidade. Ele
gera o par RSA-2048 do ActivityPub — a chave privada mora **só** no
diretório de segredos (arquivo `0600`, diretório `0700`), nunca no
banco. No banco ficam a chave pública, o perfil e o hash Argon2id da
senha. Sem `TRAMA_PASSWORD`, a identidade nasce sem senha e o painel
fica fechado até `trama-identity password-change` (com
`TRAMA_NEW_PASSWORD`).

Outros comandos da CLI: `rotate-key` (rotação com arquivo da chave
antiga), `token-create <nome> <escopos>`, `token-list`,
`token-revoke <id>` e `password-reset` (redefine a senha sem a
atual, lendo a nova de `TRAMA_PASSWORD` — o caminho de
recuperação quando a senha se perdeu; registra o evento
`password_reset` na trilha de identidade).

## 3. Subir o servidor

```sh
export TRAMA_DB=/srv/trama/trama.db
export TRAMA_SECRETS_DIR=/srv/trama/secrets
export TRAMA_BIND=127.0.0.1:3000
# Opcional: TRAMA_MEDIA_DIR (padrão: `media/` ao lado do banco)
trama-server
```

Sem `TRAMA_SECRETS_DIR`, a face pública e a verificação do inbox
funcionam, mas nada sai assinado: a entrega ActivityPub espera na fila
e o painel `/admin` responde 503. Um worker interno processa as filas
(webmention e entrega AP) a cada 30 s. Gatilhos manuais de uma passada:
`trama-server --process-webmentions`, `--process-ap`,
`--send-webmentions <slug>`, `--deliver-ap <slug>`,
`--upload-media <arquivo> [--alt <texto>]`.

Conferência rápida: `GET /healthz`, `GET /`, `GET /feed.xml`,
`GET /.well-known/webfinger?resource=acct:<handle>@<domínio>`.

## 4. Atrás de um proxy reverso (exemplo genérico)

O Trama espera terminar HTTP atrás de um proxy que cuide de TLS. A
`TRAMA_BASE_URL` do setup precisa ser a URL pública final (com
`https://`), porque é dela que nascem URLs canônicas, actor e WebFinger.

Exemplo com Caddy (genérico, fora de qualquer repo de infraestrutura):

```
lumen.pink {
    reverse_proxy 127.0.0.1:3000
}
```

## 5. Backup

Três coisas, sempre juntas:

1. **Banco**: `trama.db` (com `-wal`/`-shm` se copiar a quente; o
   caminho seguro é parar o servidor ou usar `sqlite3 trama.db
   ".backup copia.db"`).
2. **Mídia**: o diretório de mídia inteiro (arquivos nomeados por hash).
3. **Segredos**: o diretório de segredos inteiro — chave privada
   ActivityPub e segredo de sessão. **Sem ele, a identidade não se
   restaura**: o banco sozinho não assina mais como o mesmo actor.

Restaurar é devolver os três para os mesmos caminhos e subir o
servidor. Guarde a cópia dos segredos com o mesmo cuidado da chave:
quem tem o diretório de segredos é a instância.

## 6. Limites conhecidos da 0.1.0

Ver `docs/LAUDO-0.1.0.md`: sem interface de seguir/interagir com
instâncias remotas (a entrega AP de publicação vai para as
seguidoras), sem Micropub/Passkeys/PWA, um único actor por instância.

## 7. IndieAuth e tokens

A instância é um servidor IndieAuth completo (plano #28–#31;
SPEC-012 a SPEC-015): clientes externos se autenticam como a
operadora sem nunca ver a senha dela.

### Como um cliente se autentica

1. **Descoberta**: a home anuncia `authorization_endpoint`
   (`/auth/authorize`) e `token_endpoint` (`/auth/token`) no
   cabeçalho `Link` e nas tags `<link>`; a metadata RFC 8414 está
   em `GET /.well-known/oauth-authorization-server`.
2. **Autorização**: o cliente manda a operadora para
   `/auth/authorize` com `client_id` (a URL do cliente),
   `redirect_uri`, `state` e desafio PKCE S256 — PKCE é
   obrigatório. A operadora entra com a senha do painel e consente
   numa tela que mostra o cliente e os escopos pedidos; o
   `redirect_uri` precisa estar entre os que a página do próprio
   cliente declara. O retorno ao cliente leva um código de uso
   único, válido por 10 minutos.
3. **Token**: o cliente troca o código em `POST /auth/token`
   (com o verificador PKCE). Com escopos consentidos, recebe
   `access_token` Bearer; sem escopo (fluxo de identidade, o do
   IndieLogin), a resposta é só o `me` — nenhum token nasce.
4. **Uso e verificação**: o Bearer autentica contra o mesmo cofre
   dos tokens de API (abaixo). Qualquer servidor de recurso pode
   conferir um token em `GET /auth/token` com
   `Authorization: Bearer <token>`: válido devolve `me`,
   `client_id` e `scope`; inválido ou revogado, `401`.

### Escopos

Os canônicos do ADR-005 — é o máximo que um cliente pode pedir, e
o consentimento pode conceder menos:

| Escopo | Permite |
| --- | --- |
| `post:write` | criar e editar posts |
| `media:upload` | enviar mídia |
| `reactions:read` | ler as reações recebidas |

Token válido sem o escopo da operação recebe `403`
(`insufficient_scope`); token inválido ou revogado, `401`. As duas
origens — `api` (CLI) e `indieauth` (consentimento) — passam pela
mesma régua.

### Revogar (inclusive tokens IndieAuth)

Uma via só, a CLI de identidade, sobre o cofre inteiro:

```sh
trama-identity token-list            # mostra id, nome, escopos e origem
trama-identity token-revoke <id>     # revoga qualquer token, das duas origens
```

Na listagem, token IndieAuth aparece com origem `indieauth`, nome
`indieauth:<client_id>` e o cliente ao lado. Revogado, ele falha na
verificação e em qualquer operação na hora — não há expiração por
tempo, a validade de um Bearer se encerra por revogação.

### Estado da superfície de API

Criar posts, enviar mídia e ler reações **ainda são só do painel**
(`/admin/*`, com sessão): não há rota de API (Micropub) nesta
versão, então nenhum cliente posta com Bearer por enquanto. A
régua de autenticação e escopo está pronta e provada
(SPEC-015) para a primeira rota de API ligar nela — até lá, o
Bearer serve à verificação por servidores de recurso externos.

### Pendente pós-deploy: a prova viva

Com esta versão no ar em produção, falta a prova externa do
ticket #31, registrada lá: autenticar em
https://indielogin.com com o domínio da instância (o fluxo de
identidade acima) e rodar os Receiver Tests do
https://webmention.rocks (R1: aceitar webmention válida com 202;
R2: inválidas com 400), anotando o resultado no ticket.

## 8. Raiz de tenants: um domínio por pasta (ADR-007)

Além do modo das seções 2–3 (um domínio, caminhos por
`TRAMA_DB`/`TRAMA_SECRETS_DIR`), o servidor sobe a partir de uma
**raiz de tenants** (SPEC-020): uma pasta por domínio, e a pasta
é a unidade portável da pessoa — copiar a pasta é migrar o
domínio inteiro.

```text
/srv/trama/tenants/
  trama.2lp.in/
    tenant.toml   (handle = "lumen"; display_name e domain opcionais)
    trama.db
    media/
    secrets/
```

```sh
export TRAMA_TENANTS_DIR=/srv/trama/tenants
export TRAMA_TENANT=trama.2lp.in   # tenant dos comandos de uma vez e do laço periódico
trama-server
```

Regras do modo:

- O nome da pasta **é** o domínio. O `tenant.toml` pede só o
  `handle`; `display_name` é opcional e `domain`, se declarado,
  tem de ser igual ao nome da pasta (trava contra cópia de pasta
  esquecida). Campo desconhecido no `tenant.toml` é erro.
- Na partida, **todos** os tenants da raiz são validados: pasta
  incompleta ou inválida (sem `tenant.toml`, sem `trama.db`, sem
  `media/` ou `secrets/`, handle vazio, nome que não é domínio)
  derruba a partida com erro que nomeia a pasta e o problema.
  Nada é ignorado em silêncio.
- No modo servidor, o processo serve **todos** os domínios da
  raiz de uma vez, resolvendo cada requisição pelo `Host`
  (SPEC-021): painel, IndieAuth, Micropub, Webmention,
  ActivityPub e mídia de um domínio não enxergam os dos outros —
  banco, segredos, sessões e tokens são os de cada pasta. Pedido
  com `Host` fora da raiz é **404 nomeado** (nomeia o domínio e
  não serve conteúdo de ninguém); `GET /healthz` é do processo e
  responde com qualquer `Host`. O estado por tenant se consulta
  no painel de cada domínio (`/admin/health`, com o `Host` dele).
- `TRAMA_TENANT` não escolhe mais "o servido": nomeia o tenant
  dos **comandos de uma vez** (`--send-webmentions`,
  `--deliver-ap`, `--process-*`, `--upload-media`). Com vários
  tenants e nenhuma escolha, os comandos recusam listando os
  domínios. O **laço periódico** das filas itera todos os
  tenants da raiz, um de cada vez (#53), reusando as filas de
  cada banco — `TRAMA_TENANT` não o restringe; um nome
  explícito segue validado na partida.
- Os modos são excludentes: `TRAMA_TENANTS_DIR` combinada com
  `TRAMA_DB` ou `TRAMA_SECRETS_DIR` é erro de configuração
  ambígua. `TRAMA_MEDIA_DIR` segue valendo como sobrescrita
  pontual da mídia no modo de um domínio só e nos comandos de
  uma vez.
- Backup e migração, neste modo, são por pasta de tenant: os
  três itens da seção 5 moram juntos dentro dela.

### Criar e operar tenants pela CLI de identidade

Tenant novo nasce pela CLI de identidade (SPEC-023), não à
mão: `tenant-create` materializa a pasta no layout acima e
roda o setup de identidade dentro dela — chaves, segredo de
sessão, perfil com a base derivada do domínio
(`https://<domínio>`) e a senha inicial de `TRAMA_PASSWORD`,
pelo fluxo seguro de sempre (segredo nunca em argumento).

```sh
export TRAMA_TENANTS_DIR=/srv/trama/tenants
export TRAMA_HANDLE=blau
export TRAMA_DISPLAY_NAME="Blau"     # opcional
export TRAMA_PASSWORD=...            # opcional; sem ela, a
                                     # senha nasce depois pelo
                                     # fluxo da seção 2
trama-identity tenant-create blau.2lp.in
```

O `tenant.toml` criado já traz a trava `domain`. Criar um
tenant cuja pasta já existe é recusa nomeada — a CLI não
adota nem sobrescreve; domínio inválido idem, antes de tocar
o disco.

Os comandos de identidade de sempre (`setup`, `rotate-key`,
`password-change`, `password-reset`, `token-create`, `token-list`,
`token-revoke`) operam **num tenant** quando a raiz está
configurada: o escolhido por `TRAMA_TENANT` (ou `--tenant`,
antes do comando), ou o único da raiz. Com vários e nenhuma
escolha, a CLI recusa listando os domínios — operar no
tenant errado é operar na pessoa errada. Cada comando abre
só o banco e os segredos da pasta escolhida: token criado
num tenant não existe nos outros.

```sh
export TRAMA_TENANTS_DIR=/srv/trama/tenants
trama-identity --tenant blau.2lp.in token-create blau-cli post:write
trama-identity --tenant trama.2lp.in token-list
```

Senha perdida se recupera com `password-reset`: redefine sem
pedir a atual, lendo a nova de `TRAMA_PASSWORD` e registrando o
evento `password_reset` na trilha do tenant. Na instância em
contêiner:

```sh
docker exec -e TRAMA_PASSWORD <contêiner> \
    trama-identity --tenant blau.2lp.in password-reset
```

No modo tenant, o `setup` deriva o handle do `tenant.toml` e
a base do domínio quando `TRAMA_HANDLE`/`TRAMA_BASE_URL` não
estão definidas (ambiente explícito sempre vence o derivado).
Sem raiz configurada, a CLI é a histórica das seções 2 e 7.

### Adotar o layout numa instalação de um domínio só

Uma instalação de um domínio só (a forma das seções 2–3)
adota o layout **sem migrar dados**: os arquivos que ela já
tem são os arquivos do tenant — é mover, não converter. A
execução numa instalação viva é ato de operação, com o
processo parado:

1. Parar o processo do Trama.
2. Criar a raiz e a pasta do domínio dentro dela:
   `mkdir -p /srv/trama/tenants/trama.2lp.in`.
3. Mover o `trama.db`, a pasta `media/` e a pasta `secrets/`
   atuais para dentro de `tenants/trama.2lp.in/`, nos lugares
   do desenho acima.
4. Escrever o `tenant.toml` da pasta com o `handle` da
   identidade existente — e a trava `domain = "trama.2lp.in"`,
   recomendada:

   ```toml
   handle = "lumen"
   domain = "trama.2lp.in"
   ```

5. No serviço, apontar `TRAMA_TENANTS_DIR` para a raiz e
   aposentar `TRAMA_DB`/`TRAMA_SECRETS_DIR` dele (os dois
   juntos são configuração ambígua, e a partida recusa).
6. Subir o processo: a descoberta valida o tenant na partida
   — pasta incompleta ou `tenant.toml` divergente derruba a
   subida com erro nomeado, sem servir nada.

Conferência rápida pós-adoção: a home do domínio responde
com o h-card de sempre, e `trama-identity token-list` (com
`TRAMA_TENANTS_DIR` no ambiente) lista os tokens que já
existiam — perfil, senha, tokens e mídia são os mesmos de
antes da mudança, porque nenhum byte deles foi convertido.
