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
`token-revoke <id>`.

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
