SPEC-002: Adapter ATProto / Bluesky (crates/trama-adapter-atproto)
Status: Especificado
Crate: crates/trama-adapter-atproto
Dependência única interna: trama-core
1. Modelo Mental do ATProto / Bluesky (Por Baixo dos Panos)
Diferente do ActivityPub (push servidor-a-servidor) e do Nostr (broadcast para relays burros), o ATProto modela cada conta como um repositório de dados assinado e versionado hospedado em um PDS (Personal Data Server, como bsky.social ou um PDS próprio):

Identidade (DID): o identificador permanente da conta não é o @handle, mas um DID imutável (ex.: did:plc:ewvi7nxzyoun6zhxrhs64oiz ou did:web:lumen.pink). O handle (@lumen.pink) é apenas um ponteiro DNS/HTTPS que resolve para o DID.
Registros (AT-URI e CID): cada post, curtida ou repost é um registro JSON validado por um schema estrito (Lexicon) e endereçado por: at://<did>/<collection>/<rkey> (ex.: at://did:plc:.../app.bsky.feed.post/3lbxyz...) acompanhado de um CID (Content Identifier, hash criptográfico estilo IPFS).
XRPC: a comunicação com o PDS acontece via chamadas HTTP RPC padronizadas (/xrpc/com.atproto.repo.createRecord, /xrpc/app.bsky.feed.getLikes, etc.).
Texto Plano + Facets (Sem HTML nem Markdown nativo): o Bluesky rejeita HTML e não interpreta Markdown no servidor. Links clicáveis, menções (@handle) e hashtags (#tag) são enviados separados do texto em um array facets, usando índices exatos de bytes UTF-8 (byteStart e byteEnd).
2. Autenticação e Sessão com o PDS
Para operadoras que já têm conta no Bluesky (ou PDS próprio) e querem usar o Trama sem implementar um PDS completo do zero:

Credenciais configuradas (ADR-005):
identifier: handle (lumen.pink) ou DID (did:plc:...).
app_password: senha de aplicativo gerada em Configurações -> Privacidade e Segurança -> Senhas de aplicativo (nunca a senha principal).
pds_url: padrão https://bsky.social (ou URL do PDS customizado).
Fluxo de Sessão XRPC:
POST {pds_url}/xrpc/com.atproto.server.createSession com {"identifier", "password"} -> retorna accessJwt, refreshJwt e o did canônico.
Cachear accessJwt em memória/segredo cifrado e renovar via POST /xrpc/com.atproto.server.refreshSession quando expirar ou retornar ExpiredToken.
3. Mapeamento de Saída (UniversalEntry -> Lexicons Bluesky)
UniversalEntry.type
Collection / Lexicon
Estratégia de Serialização
note

Converte Markdown para texto plano limpo; se passar de 300 graphemes, trunca em 270 graphemes e anexa ... + canonicalUrl (com link card app.bsky.embed.external).
article, review, event, bookmark

Monta resumo curto (title + summary) + app.bsky.embed.external (cartão de link com título, descrição, URI canônica e thumbnail opcional enviada via uploadBlob).
photo

Faz upload de até 4 imagens via com.atproto.repo.uploadBlob (máx. 1 MB por imagem) e anexa em app.bsky.embed.images preservando alt text.
audio, video

Envia cartão de link app.bsky.embed.external apontando para a página canônica no Trama (onde o player completo fica hospedado).
reply

Se responder a um at:// URI conhecido: preenche campo obrigatório reply: { root: { uri, cid }, parent: { uri, cid } }. Se responder a URL web externa: cria post citando a URL no texto/embed.
like

Exige alvo ATProto (subject: { uri, cid }). Se o alvo for apenas URL web sem at://, não cria registro órfão no PDS.
repost

Exige alvo ATProto (subject: { uri, cid }).
Payload de Criação (POST /xrpc/com.atproto.repo.createRecord)
{
  "repo": "did:plc:...",
  "collection": "app.bsky.feed.post",
  "record": {
    "$type": "app.bsky.feed.post",
    "text": "Testando o Trama no #fediverso https://lumen.pink",
    "langs": ["pt"],
    "facets": [
      {
        "index": { "byteStart": 21, "byteEnd": 31 },
        "features": [{ "$type": "app.bsky.richtext.facet#tag", "tag": "fediverso" }]
      },
      {
        "index": { "byteStart": 32, "byteEnd": 50 },
        "features": [{ "$type": "app.bsky.richtext.facet#link", "uri": "https://lumen.pink" }]
      }
    ],
    "createdAt": "2026-11-22T16:15:00.000Z"
  }
}

A resposta retorna {"uri": "at://did:plc:.../app.bsky.feed.post/...", "cid": "bafyrei..."}, gravados respectivamente em syndications.external_id e syndications.external_cid.
4. Algoritmo Crítico: Cálculo de facets em UTF-8
Este é o ponto que mais quebra implementações iniciantes no Bluesky:

O limite de tamanho do texto é medido em Graphemes Unicode (máximo 300 graphemes — usar a crate unicode-segmentation em Rust).
Os índices byteStart e byteEnd das facets são medidos em bytes UTF-8 (exatamente str::len() e índices de slice &text[start..end] em Rust!).
Nunca usar contagem de .chars().count() para calcular byteStart/byteEnd, pois qualquer acento (é, ç, ã) ou emoji ocupa de 2 a 4 bytes em UTF-8 e deslocaria todos os links/tags seguintes.
Para menções (@handle): resolver primeiro GET /xrpc/com.atproto.identity.resolveHandle?handle=... para obter o did; se o handle não existir no ATProto, manter como texto simples sem criar facet inválida (o PDS rejeita facets com DID malformado).
5. Pipeline de Entrada (AppView -> UniversalReaction)
Sem depender de Firehose global, o adapter consulta a API pública do AppView (https://public.api.bsky.app) periodicamente para os registros ativos na tabela syndications (protocol = 'bluesky'):

Curtidas: GET /xrpc/app.bsky.feed.getLikes?uri=<at_uri>&limit=100
Mapeia cada item para ReactionType::Like.
external_id: URI do registro de like ou <at_uri>#like:<actor_did> (garantindo chave única determinística).
Reposts: GET /xrpc/app.bsky.feed.getRepostedBy?uri=<at_uri>&limit=100
Mapeia para ReactionType::Repost com external_id = "<at_uri>#repost:<actor_did>".
Respostas e Threads: GET /xrpc/app.bsky.feed.getPostThread?uri=<at_uri>&depth=6
Percorre recursivamente thread.replies.
Ignora respostas cujo author.did == meu_did (Self-Echo Guard, ADR-004).
Mapeia cada reply para ReactionType::Reply, usando o próprio post.uri (at://...) como external_id e resolvendo parent_reaction_id pelo parent.uri.
Quotes (Posts com citação): GET /xrpc/app.bsky.feed.getQuotes?uri=<at_uri>&limit=50
Mapeia para ReactionType::Quote usando post.uri como external_id.
6. Armadilhas e Decisões para a Natasha
Contagem dupla entre unicode-segmentation e bytes UTF-8: validar tamanho do post com text.graphemes(true).count() <= 300, mas calcular offsets de links e tags sempre sobre índices de byte da String Rust.
Upload de Blob tem limite de 1.000.000 bytes (~976 KB) no Bluesky: se o anexo original em BlobStore for uma foto maior que isso, o adapter deve usar uma variante reduzida/otimizada (ou publicar link card em vez de falhar o post inteiro).
Respostas no Bluesky exigem tanto root quanto parent (URI + CID): por isso a tabela syndications possui a coluna external_cid dedicada (ADR-002) — sem o CID gravado na publicação original, o Trama não conseguiria responder nem encadear threads próprias no Bluesky.
