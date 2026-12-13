ADR-004: Pipeline de Ingestão de Reações (UniversalReaction), Resolução de Alvos e Prevenção de Loops de Federação
Status: Aceito
Data: 2026-11-22
Contexto
Ao sindicar uma mesma publicação (UniversalEntry) para múltiplas redes (ActivityPub, IndieWeb/Webmention, Nostr, Bluesky/ATProto) e coletar interações de volta (backfeed), surgem três riscos operacionais críticos:

Perda de vínculo (Orphan Reactions): uma resposta ou curtida externa pode apontar para a URL canônica do blog, para o URI ActivityPub, para o at:// URI do Bluesky ou para o event ID hexadecimal do Nostr.
Loops infinitos de eco/sindicação: quando o Trama ingere uma reação externa e a exibe na página canônica com microformats2, um crawler ou ponte externa (ex.: Bridgy) pode detectar aquela reação como um novo post e reenviá-la de volta como Webmention ou atividade AP, criando eco infinito.
Injeção de HTML/XSS e exaustão de recursos: payloads recebidos no inbox ActivityPub ou via Webmention contêm HTML arbitrário de terceiros e podem disparar fetches em cascata (SSRF ou loops de busca de threads).
Decisão
Estabelecer um pipeline determinístico de 5 estágios para toda interação recebida antes de persistir na tabela reactions, além de regras estritas contra re-sindicação de conteúdo ingerido.
1. Estágios do Pipeline de Ingestão
Estágio 1: Autenticação e Integridade de Borda
ActivityPub: verificação obrigatória de HTTP Signature (Signature / Digest) buscando a chave pública do ator remoto (com cache local de chaves).
Nostr: validação criptográfica da assinatura Schnorr (sig) e conferência do SHA-256 do evento (id).
Bluesky / ATProto: leitura direta de registros autenticados no AppView / PDS ou validação de DID do autor.
Webmention: enfileiramento assíncrono para verificação HTTP GET na URL source, confirmando a presença real de um link (u-in-reply-to, u-like-of, u-repost-of ou a[href]) apontando para target (prevenção de spam cego).
Estágio 2: Resolução Reversa de Alvo (TargetResolver)
Extrair o identificador referenciado no evento externo (inReplyTo, object, tag e/a no Nostr, reply.parent/subject no Bluesky, target no Webmention).
Consultar primeiro entries.canonical_url (match direto na web).
Se não houver match direto, consultar o índice único (protocol, external_id) na tabela syndications.
Caso a reação seja uma resposta a outra reação já ingerida (thread aninhada), resolver parent_reaction_id na tabela reactions e herdar o entry_id da raiz.
Se nenhum alvo local corresponder: descartar silenciosamente (ou registrar em log de debug com rate-limit) sem armazenar lixo no banco.
Estágio 3: Normalização Semântica e Sanitização
Mapear o tipo nativo para o enum restrito ReactionType (like, reply, repost, quote, bookmark).
Sanitizar content_html com allowlist estrita de tags seguras (<p>, <br>, <a>, <em>, <strong>, <code>, <pre>, <blockquote>), removendo <script>, <iframe>, estilos inline e atributos on*.
Normalizar dados do ator (actor_name, actor_handle, actor_url, actor_avatar).
Estágio 4: Deduplicação Idempotente
Executar INSERT INTO reactions ... ON CONFLICT(protocol, external_id) DO UPDATE SET content_html = excluded.content_html, actor_name = excluded.actor_name, actor_avatar = excluded.actor_avatar (permitindo atualizar edições legítimas sem duplicar contagem).
Para exclusões (Delete no AP, kind 5 no Nostr, registro removido no Bluesky ou HTTP 410 Gone em re-verificação de Webmention): remover o registro correspondente em reactions via (protocol, external_id).
2. Regras Anti-Loop de Federação (Barreira de Eco)
Reações ingeridas nunca entram na federation_queue: registros da tabela reactions são estritamente dados de leitura/exibição local. O motor POSSE só dispara saída para registros criados localmente na tabela entries.
Filtro de auto-eco (Self-Echo Guard): antes de ingerir qualquer evento vindo de relays Nostr, AppView Bluesky ou Webmention, verificar se o autor (actor_handle / did / pubkey / domínio) pertence às próprias identidades configuradas do Trama. Se for um evento gerado pelo próprio Trama durante a sindicação, descartar imediatamente.
Marcação HTML na renderização pública: ao renderizar reactions na página HTML do post (para visitantes web), omitir classes h-entry de nível raiz ou marcá-las explicitamente dentro de contêineres de comentários (u-comment h-cite), evitando que parsers externos confundam comentários agregados com novas publicações do autor.
3. Estratégia de Coleta por Protocolo
Protocolo
Mecanismo de Entrada
Orçamento / Limite Operacional
ActivityPub
Push via endpoint /inbox
Validação síncrona de assinatura; fetch de ator remoto com timeout de 5s e cache de 24h.
Webmention
Push via /webmention + verificação assíncrona
Limite de download de 512 KB por source HTML; timeout de 5s; bloqueio de IPs privados (anti-SSRF).
Nostr
Pull periódico via Cron / worker (REQ com filtro #e e #a)
Janela deslizante (ex.: últimas 72h de posts ativos + verificação diária para posts antigos); conexão efêmera fechada no EOSE.
Bluesky (ATProto)
Pull periódico via API pública (getLikes, getRepostedBy, getPostThread)
Cursor/paginação incremental apenas para at:// URIs registrados em syndications.
Twtxt
Sem canal estruturado de reação
Não faz polling de reações; apenas gera o feed de saída.
Alternativas Consideradas e Rejeitadas
Re-sindicar replies recebidas de uma rede para todas as outras (ponte bidirecional automática): rejeitado porque transforma o Trama em um spammer/relay não solicitado, viola consentimento de autores remotos e cria loops infinitos entre pontes (ex.: Bridgy Fed).
Manter conexão permanente com o Firehose global do ATProto: rejeitado por consumir banda e CPU incompatíveis com instâncias gratuitas (OCI Micro 1 GB RAM e Cloudflare Workers).
Consequências e Árvore de Decisão para a Natasha
Árvore de Decisão de Suporte / Operação
Uma reação externa apareceu duplicada no painel?
Verificar a chave (protocol, external_id):
Mesmo protocolo e ID: O índice único impede duplicação. Investigar falha de isolamento de banco de dados ou colisão de schema.
Protocolos distintos: (Ex.: o mesmo usuário curtiu a publicação via Nostr e via Mastodon). Manter ambas as entradas registradas, exibindo-as com suas respectivas badges de origem na interface.
É necessário adicionar um novo protocolo de entrada ao Trama?
Ação: Não reimplementar as regras de ingestão. O novo protocolo deve apenas transformar o evento recebido no DTO estático IncomingReactionCandidate e entregá-lo ao ReactionIngestor central localizado no trama-core.
Resultado: O novo protocolo herdará automaticamente todas as etapas de sanitização HTML, resolução de alvo reversa, deduplicação idempotente e barreiras anti-loop.
Validação de requisições de rede de saída (SSRF Guard):
Requisito obrigatório: Qualquer fetch HTTP iniciado pelo pipeline de ingestão (seja para busca do source no Webmention ou do JSON-LD de actor no ActivityPub) deve ser executado através do validador de URL central.
Regra de bloqueio: Rejeitar estritamente conexões direcionadas a endereços internos ou reservados: localhost, 127.0.0.0/8, 10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16 e 169.254.0.0/16.
