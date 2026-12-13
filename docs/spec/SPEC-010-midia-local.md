# SPEC-010: Mídia local (ticket #12)

Status: Implementado nesta fatia
Base: empilhada sobre o PR #23 (ticket #11) — o upload entra pelo
compositor da operadora e pelo binário; nada mergeia até a avaliação
final da Lumen.

Mídia mora ao lado do banco (ADR-006), em diretório próprio configurável
(`TRAMA_MEDIA_DIR` ou `--media-dir`; padrão: `media/` ao lado do arquivo
do banco). O banco guarda só o `MediaAttachment` (URL pública, tipo,
dimensões, hash) — os bytes nunca entram no SQLite. Mocambo como
BlobStore é adapter futuro, fora desta fatia.

## Crate `trama-media`

Fronteira do pipeline: recebe bytes brutos de upload, devolve
`StoredMedia` (hash, nomes de arquivo, tipo real, dimensões). Não conhece
HTTP nem banco; servidor e CLI são os chamadores.

### Identidade por conteúdo

- O nome do arquivo é o **SHA-256 dos bytes gravados** (para imagem, os
  bytes já processados; para áudio/vídeo, os bytes originais validados).
  Mesmo conteúdo ⇒ mesmo arquivo: dedup natural, sem tabela nova.
- Nome de arquivo **nunca** vem de quem envia. O nome original do upload
  é ignorado por completo — sem path traversal por construção.
- Variantes de imagem: `<sha256>.<ext>` (principal) e
  `<sha256>-thumb.<ext>` (miniatura). URL estável: `/media/<arquivo>`.
- Escrita atômica (temporário + rename); se o arquivo já existe com o
  mesmo conteúdo, nada é reescrito e o resultado marca `deduplicated`.

### Tipo real, nunca o declarado

O tipo é detectado da assinatura do conteúdo (magic bytes), nunca da
extensão nem do `Content-Type` do upload:

- Imagem: JPEG, PNG, WebP, GIF.
- Áudio: MP3, Ogg, WAV, FLAC, MP4 de áudio (M4A).
- Vídeo: MP4, WebM.
- **SVG não é aceito** como upload de imagem nesta fatia: é XML com
  script em potencial, não bitmap. SVG disfarçado de outro tipo também
  cai, porque a detecção é pelo conteúdo.
- Qualquer outra coisa (executável, texto, formato fora da lista) é
  rejeitada com erro tipado.

Tetos de tamanho, por tipo real: imagem 20 MiB, áudio 64 MiB, vídeo
256 MiB. Acima do teto, rejeição antes de qualquer processamento.

### Processamento de imagem (Rust puro, crate `image`)

- Decodifica, aplica a **orientação do EXIF** (rotação/espelho) sobre os
  pixels e **re-encoda**: a versão gravada — e portanto a servida — não
  carrega EXIF nem metadado algum. GPS de foto de celular não vaza.
- Largura máxima da variante principal: 1600 px (só reduz, nunca amplia).
  Miniatura: 320 px de largura. GIF animado é re-encodado quadro a
  quadro, sem metadados; a miniatura de GIF é PNG estático do primeiro
  quadro.
- JPEG sai com qualidade 85; WebP sai sem perdas (o encoder puro da
  crate `image` não faz lossy); PNG fica PNG.
- O original do upload **não é guardado** para imagem: guardar o
  original guardaria o EXIF que acabamos de tirar.

### Áudio e vídeo

Guardados como enviados, **sem transcodificar** nesta fatia — só o tipo
é validado pela assinatura. Consequência declarada: metadados de
áudio/vídeo (ID3, átomos) **não** são removidos nesta fatia; a remoção
de EXIF/metadados vale para imagem. Sem variantes para áudio/vídeo.

### Coleta de lixo: não há

Apagar uma entrada **não** apaga mídia. Como o nome é o hash do
conteúdo, o mesmo arquivo pode ser referenciado por várias entradas;
nesta fatia não há contagem de referências nem GC automático — política
declarada: mídia órfã fica no disco até uma fatia futura de coleta.
Disco de single-tenant cresce devagar; apagar por engano seria pior.

## Servidor

- `GET /media/{arquivo}`: serve o arquivo com o `Content-Type` do tipo
  real gravado, `Cache-Control: public, max-age=31536000, immutable`
  (o nome é o hash: conteúdo naquele nome nunca muda) e
  `X-Content-Type-Options: nosniff`. Nome fora do padrão estrito
  (`<64 hex>[ -thumb].<ext conhecida>`) é 404 — sem listagem de
  diretório, sem caminho relativo, sem decodificação de truques.
- `POST /admin/media/upload` (sessão + CSRF, multipart): recebe o
  arquivo e o alt, grava pela `trama-media` e redireciona de volta ao
  compositor (`/admin/compose?type=photo&photo_url=…&photo_alt=…`) com a
  URL local absoluta pré-preenchida. Erro de tipo/tamanho volta como
  página de erro do painel, sem gravar nada.
- O compositor continua `application/x-www-form-urlencoded` (o
  `photo_url` aceita a URL local como aceitava qualquer URL); o upload é
  um formulário multipart próprio na página de composição. Decisão
  declarada: não trocar a codificação do compositor inteiro por causa
  de um campo.

## CLI

`trama-server --upload-media <arquivo> [--alt <texto>]` grava no
diretório de mídia configurado e imprime o resultado (URL, hash, tipo,
dimensões, miniatura) — mesmo caminho da função, sem HTTP.

## O que não entra

- Transcodificação ou strip de metadados de áudio/vídeo.
- SVG, HEIC/AVIF e outros formatos fora da lista.
- GC de mídia órfã e contagem de referências.
- BlobStore remoto (Mocambo) — adapter futuro.
- Blurhash (o campo existe no modelo; gerar fica para fatia futura).
