SPEC-006: Adapter ActivityPub Polimórfico (crates/trama-adapter-activitypub)
Status: Implementado (leitura no #8; inbox, seguidores, assinaturas e entrega no #9)
Nota de implementação (2026-12-13): onde esta spec e o ADR-006/decisões dos
PRs do #8/#9 divergem, vale o implementado — outbox lista public+unlisted (não
só public), seguidoras/seguindo expõem só contagem, `bookmark` não federa
(sem equivalente AP), `alsoKnownAs` só com URIs de actor declaradas (rel_me
vira PropertyValue). Do #9: janela do `date` assinado é ±5 minutos; cache de
ator remoto de 24h com uma rebusca em falha de assinatura (rotação); atividade
para alvo inexistente é descartada em silêncio com 202 (ADR-004), não 4xx;
Block remoto vira blocklist local do ator (não do domínio); entrega com 4xx
definitivo (exceto 429) ou 3xx morre sem retry, 429/5xx/rede tentam até 5
vezes; fetch de actor/objeto é assinado quando a instância remota responde
401/403 ao anônimo (authorized fetch). `federated_only` servido por fetch
assinado continua fora desta fatia: a verificação de assinatura de GET de
terceiro no caminho de leitura entra com uso real pedindo.
Tipos além da fatia (Audio/Video/Review/Event...) seguem especificados, não
implementados, até uso real (ADR-006).
Crate: crates/trama-adapter-activitypub
Dependência única interna: trama-core
1. Modelo Mental: Um Único Actor Polimórfico para Todo o Fediverso
Conforme o ADR-001, o Trama rejeita rodar instâncias separadas atrás de um proxy reescritor. Em vez disso, expõe um único Actor Person (https://lumen.pink/ap/actor) capaz de emitir e interpretar os diferentes sub-vocabulários do ActivityStreams 2.0:

Microblogging & Fotos: Mastodon, GoToSocial, Misskey, Pixelfed (Note + Image attachments).
Artigos Longos: WriteFreely, Plume, Ghost (Article).
Leituras & Catálogo: BookWyrm, NeoDB (Review / Read + extensões schema.org).
Áudio & Podcasts: Funkwhale, Castopod (Audio + metadados de faixa/episódio).
Vídeo: PeerTube (Video + URLs diretas MP4/HLS e miniaturas).
Eventos: Mobilizon, Gancio (Event + Accept / TentativeAccept / Reject).
Fóruns & Comunidades: Lemmy, Kbin (interação com atores remotos do tipo Group, enviando Page/Note ao inbox do grupo para redistribuição via Announce).
2. Descoberta, Endpoints e Segurança Criptográfica
Endpoints Expostos pelo Adapter
GET /.well-known/webfinger?resource=acct:lumen@lumen.pink: retorna JRD (application/jrd+json) apontando rel="self" (type="application/activity+json") para o Actor URI.
GET /ap/actor: retorna o documento JSON-LD Person com @context estendido (as, security, toot, schema, pt), inbox, outbox, followers, following, endpoints.sharedInbox, publicKey e alsoKnownAs.
POST /ap/inbox e POST /ap/shared-inbox: recepção de atividades assinadas de instâncias remotas.
GET /ap/outbox: OrderedCollection paginada (OrderedCollectionPage) expondo apenas entradas públicas (visibility == "public").
GET /ap/objects/{id}: resolução direta de qualquer objeto federado por URI canônica (content negotiation: retorna JSON-LD para Accept: application/activity+json e redireciona ou renderiza HTML mf2 para navegadores).
HTTP Signatures (Entrada e Saída)
Saída: assina cabeçalhos (request-target), host, date e digest (SHA-256 do body) usando a trait Signer (WebCrypto na Cloudflare ou Rust nativo na VPS, conforme ADR-002).
Entrada: toda requisição no /inbox sem assinatura HTTP válida é rejeitada com 401 Unauthorized antes de tocar no banco. Chaves públicas de atores remotos são cacheadas localmente (TTL 24h) para evitar storm de requisições durante picos de interação.
3. Tabela de Mapeamento Polimórfico (UniversalEntry -> ActivityStreams 2.0)
UniversalEntry.type
Atividade + Objeto AS2
Campos e Extensões Específicas
Compatibilidade Alvo
note
Create -> Note
content (HTML sanitizado do Markdown), summary (CW), tag (Hashtag, Mention), attachment.

photo
Create -> Note (ou Image)
attachment com type: "Image", mediaType, name (alt-text), width, height, blurhash.

article
Create -> Article
name (título obrigatório), summary (lead), content (HTML completo), url (link canônico).

audio
Create -> Audio
name (título da faixa/episódio), url (arquivo direto MP3/OGG/Opus), duration (ISO 8601, ex: PT3M45S), metadados schema:byArtist / schema:inAlbum.

video
Create -> Video
name, content (descrição), url (lista de links com mediaType: "video/mp4"), icon (thumbnail), duration (ISO 8601).

review / read
Create -> Article / Note + schema:Review
name, content (resenha), summary, inReplyTo (URI do livro no BookWyrm/OpenLibrary quando disponível), schema:reviewRating.

event
Create -> Event
name, content, startTime (ISO 8601), endTime, location (Place ou VirtualLocation).

rsvp
Accept / TentativeAccept / Reject
object = URI do Event remoto; actor = meu Actor URI.

reply
Create -> Note (ou Page se alvo for Group)
inReplyTo = URI remoto; se context.communityGroup estiver preenchido, endereça to: [group_uri] e cc: [group_followers].

like
Like
object = URI do objeto remoto curtido.

repost
Announce
object = URI do objeto remoto compartilhado.

4. Endereçamento (to / cc) e Deduplicação de Shared Inbox
Visibilidade:
public: to: ["https://www.w3.org/ns/activitystreams#Public"], cc: ["<actor>/followers"].
unlisted: to: ["<actor>/followers"], cc: ["https://www.w3.org/ns/activitystreams#Public"].
private: não federado para fora (ou endereçado apenas a menções explícitas).
Postagem em Comunidade (Lemmy / Kbin):
Quando context.communityGroup aponta para um ator Group remoto, o adapter adiciona o URI do grupo em to e entrega diretamente no inbox daquele grupo, aguardando o Announce de volta pelo grupo.
Deduplicação de Entrega via sharedInbox:
Ao entregar uma atividade pública para centenas de seguidores espalhados em várias instâncias, o worker agrupa os destinatários pelo campo endpoints.sharedInbox do domínio remoto, enviando apenas uma requisição HTTP POST por servidor em vez de uma por usuário.
5. Pipeline de Entrada (/inbox -> Grafo Social + UniversalReaction)
Ao receber uma atividade validada no /inbox:

Gestão de Grafo Social Local (followers / following):
Follow: grava seguidora pendente/aprovada na tabela ap_followers e responde automaticamente com Accept { object: follow_activity } no inbox de origem.
Undo { object: Follow }: remove a seguidora de ap_followers.
Ingestão de Reações (ReactionIngestor, ADR-004):
Like -> ReactionType::Like (external_id = activity.id).
Announce -> ReactionType::Repost (external_id = activity.id).
Create com object.inReplyTo apontando para um objeto ou canonical_url nosso -> ReactionType::Reply (external_id = object.id).
Update -> atualiza content_html na reação existente via (protocol, external_id).
Delete / Undo -> remove a reação correspondente em reactions via (protocol, external_id).
6. Armadilhas e Decisões para a Natasha
Content Negotiation no mesmo path: instâncias Mastodon e BookWyrm frequentemente fazem GET na mesma URL que humanos abrem no navegador. Sempre despachar pelo cabeçalho Accept: se contiver application/activity+json ou application/ld+json, servir o JSON-LD do objeto; caso contrário, servir o HTML mf2 da página.
Mídia pesada (Áudio/Vídeo) sem FFmpeg: para PeerTube e Funkwhale, o Trama não transcodifica mídia em runtime; o arquivo hospedado no BlobStore (disco local ou R2) deve suportar requisições HTTP Range (Accept-Ranges: bytes) para que players remotos consigam fazer seek sem baixar o arquivo inteiro.
Gerenciamento de Limite de Caracteres por Domínio: ao enviar posts para servidores com limites estritos (como threads.net), aloque a política de truncamento apenas no worker de entrega unicast HTTP POST, preservando o objeto intacto no banco de dados, em /ap/objects/{id} e nas entregas para outras instâncias do Fediverso.
Cache de chaves públicas e backoff de instâncias mortas: servidores do Fediverso saem do ar o tempo todo. Se uma instância falhar repetidamente na entrega da federation_queue, aplicar backoff exponencial e pausar entregas após N falhas consecutivas para não travar a fila de instâncias saudáveis.
Resolução de GET e Identidade de Chunks de Fios Encadeados: Ao implementar fios para plataformas com limites estritos (como Threads), cada segmento precisa ter URI estritamente resolvível (/chunk/{n}) servida por endpoint dinâmico JSON-LD e registrada em syndications com vínculo ao entry_id canônico.
7. Interoperabilidade com Meta Threads (threads.net / threads.com)
O Meta Threads implementa o protocolo ActivityPub padrão para federação. Por esse motivo, não é necessário criar uma crate ou adapter dedicado para o Threads; todas as interações com perfis @usuario@threads.net são atendidas diretamente pelo crates/trama-adapter-activitypub.
Requisitos Técnicos Obrigatórios do Threads
HTTPS e TLS Válido: o Threads exige conexões HTTPS seguras com certificados TLS válidos (como Let's Encrypt). Requisições via HTTP ou certificados autoassinados são imediatamente rejeitadas.
HTTP Signatures e Authorized Fetch: todas as requisições POST enviadas ao inbox do Threads devem conter HTTP Signatures válidas. Adicionalmente, o Threads utiliza Authorized Fetch (Secure Mode), assinando também requisições GET ao consultar o Actor (/ap/actor) ou objetos (/ap/objects/{id}). Os endpoints do adapter devem validar a assinatura ou responder publicamente sem falhar diante dessas assinaturas.
WebFinger Estrito: a resposta para acct:usuario@dominio deve seguir rigorosamente a especificação JRD, retornando um link com rel="self" e type="application/activity+json".
Limites de Conteúdo e Entrega Unicast por Domínio:
Mecanismo de Entrega Unicast: No ActivityPub, a entrega de atividades é realizada via requisições HTTP POST individuais e assinadas para cada inbox ou sharedInbox de destino. Isso permite que o crates/trama-adapter-activitypub aplique transformações e políticas de formatação específicas por domínio de destino (ex: threads.net / threads.com) no momento da montagem do payload da entrega, sem comprometer ou truncar o objeto canônico armazenado nem o payload enviado a outras instâncias (como Mastodon, GoToSocial, Misskey ou WriteFreely).
Estratégias para Posts Acima de 500 Caracteres no Threads:
1. Truncamento com Link Canônico (Padrão): Mantém o objeto canônico completo no banco e em /ap/objects/{id}. Na entrega HTTP POST direcionada ao inbox do Threads, envia um Note resumido em aproximadamente 460 caracteres seguido de ... e do link canônico (canonical_url).
2. Thread Encadeada (Fio no Threads com Identidade e URIs Resolvíveis): O Trama fatia o texto longo em múltiplos elementos Note encadeados. Cada segmento do fio DEVE receber um ID URI próprio e resolvível via GET no padrão https://lumen.pink/ap/objects/{id}/chunk/{n} (onde n é o índice base 1 do segmento). Jamais reutilize o ID do objeto raiz nem crie URIs fictícias que retornem 404.
3. Endpoint Dinâmico GET /ap/objects/{id}/chunk/{n}: Quando o Threads (ou outra instância) efetua GET na URI do segmento para validar o Create ou o inReplyTo da parte anterior, o endpoint renderiza e retorna dinamicamente o documento JSON-LD daquele Note específico (contendo o trecho fatiado correspondente, inReplyTo apontando para a URI do chunk anterior e attributedTo apontando para o Actor).
4. Rastreamento em syndications e Ingestão de Reações Multi-chunk: Cada segmento do fio é registrado na tabela syndications vinculado ao mesmo entry_id canônico (armazenando external_id = ".../chunk/{n}"). Isso garante que interações e respostas enviadas por usuários do Threads a qualquer parte do fio sejam capturadas pelo ReactionIngestor e unificadas no post principal.
Validação e Assinatura em Requisições GET/Fetch: Quando o Threads recebe o POST com a versão resumida do payload e efetua um GET no URI do objeto (https://lumen.pink/ap/objects/{id}) para validação, o endpoint /ap/objects/{id} pode inspecionar o cabeçalho User-Agent / chave de assinatura do Threads ou servir o objeto íntegro. O Threads aceita que o objeto canônico contenha o texto completo após a notificação Create ou utiliza o preview do link.
Mídia e Anexos: aceita múltiplos anexos de imagem e vídeo em Note, exigindo mediaType explícito e URLs públicas acessíveis sem restrição de User-Agent.
Federação Opt-in: usuários no Threads precisam ativar explicitamente o compartilhamento no Fediverso. Respostas vindas de perfis remotos do Threads só serão recebidas no /inbox se o usuário remoto tiver ativado essa funcionalidade e interagir com seu Actor.
Tipos sem Suporte Nativo: o Threads atualmente não oferece suporte nativo a tipos específicos como Group, Event ou enquetes customizadas.
