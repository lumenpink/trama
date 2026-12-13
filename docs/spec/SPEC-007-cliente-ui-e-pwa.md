SPEC-007: Cliente Web, Compositor Universal e Timeline Unificada
Status: Especificado
Escopo: Interface Pública (h-entry / Jardim) + Painel Autenticado PWA + API Interna (/api/v1/*)
Compatibilidade: Binário único (trama-server via rust-embed) e Edge (trama-edge no Cloudflare Workers)
1. Princípios de Arquitetura do Cliente (Leve, Offline-First e Zero Dependência de CDN)
Para manter o Trama fiel ao orçamento de instâncias gratuitas (OCI Micro 1 GB RAM e Cloudflare Workers free tier) e garantir adoção click-and-go por pessoas não técnicas:

Zero pipeline Node.js/Webpack obrigatório no servidor: toda a camada web (HTML templates + CSS + JS vanilla/Web Components enxutos) é empacotada dentro do próprio binário Rust (rust-embed) ou servida estaticamente pelo Worker, sem exigir npm install nem servidor frontend separado.
Progressive Enhancement (HTML primeiro):
Toda a face pública (posts, jardim digital, feeds, reações agregadas) é entregue como HTML semântico pré-renderizado no servidor/edge com Microformats2 (mf2) nativo — funciona até mesmo em navegadores text-only ou com JavaScript desativado.
O painel autenticado usa HTML enxuto + JS modular sem build complexo (Web Components nativos + Fetch API) para interatividade, preview de limites e PWA offline.
Design System Funcional:
Tema escuro de alto contraste como padrão (com suporte a prefers-color-scheme), tipografia legível sem fontes externas obrigatórias (system font stack) e layout mobile-first pensado para uso confortável tanto no celular quanto no desktop.
2. As Quatro Visões da Interface
Visão A — Face Pública & Jardim Digital (Leitura e Reações Agregadas)
Rota raiz (/): h-card da operadora (avatar, bio, links rel="me" para did:plc, npub, Git/Forge) + stream recente misto ou filtrado por tipo (Notas, Artigos, Leituras, Mídia, Eventos).
Página da Entrada (/{colecao}/{slug}):
Renderiza o conteúdo principal como article.h-entry com e-content, dt-published, p-category e links u-syndication no rodapé ("Publicado também em: Mastodon · Bluesky · Nostr · Twtxt").
Bloco Unificado de Reações (#reactions):
Barra de resumo agregada: ex. 18 curtidas · 6 respostas · 4 reposts.
Filtros rápidos por tipo (Tudo, Respostas, Curtidas, Reposts) ou por rede de origem.
Cada item exibe o avatar/nome do autor remoto, badge discreta do protocolo de origem (AP, Nostr, Bluesky, Webmention, Twtxt), timestamp e texto sanitizado.
Regra Anti-Loop (ADR-004): comentários externos são marcados estritamente como li.u-comment.h-cite dentro da lista de reações, jamais como h-entry de nível raiz.
Visão B — Compositor Universal POSSE (/admin/compose)
Uma única tela de criação que adapta os campos conforme a intenção selecionada:
Roteamento Estrito de Respostas (Isolated Reply Routing):
Respostas (entry_type = Reply) direcionadas a uma interação externa são enviadas exclusivamente para o protocolo de origem daquela reação (além da publicação local no próprio site/jardim como registro canônico u-in-reply-to). Quando in_reply_to aponta para um identificador específico de um único protocolo (ex.: URI AP, at://, nostr: ou twt hash), o compositor trava/desabilita os checkboxes de outras redes por padrão, evitando que uma conversa do Bluesky vaze como resposta sem contexto no Nostr ou Mastodon.
Compositor Polimórfico Completo (Todos os 16 EntryType + Contexto de Comunidade):
Formulário adaptativo cobrindo integralmente todos os tipos do UniversalEntry:
Conteúdo: Note, Article (com título, resumo e estágio do jardim seedling/budding/evergreen), Photo / Audio / Video (com metadados de artista/álbum/duração e alt-text).
Catálogo & Vida: Review / Read (título da obra, URI ISBN/OpenLibrary/IMDB, nota e status), Listen / Watch, Event (data/hora início/fim, local físico ou link online) e Checkin (coordenadas/local).
Interações Web & Comunidades: Reply, Like, Repost, Bookmark, Rsvp (yes/no/maybe/interested) e campo opcional de Comunidade/Grupo (community_group) para postar ou responder diretamente em grupos federados do Lemmy/Kbin.
Estratégias de Ultrapassagem dos 300 Graphemes no Bluesky (Overflow Policy):
Quando uma nota ultrapassa 300 graphemes, o cliente e o adapter Bluesky oferecem duas estratégias configuráveis no preview antes de publicar:
Modo Cartão de Link (Padrão): trunca em ~270 graphemes + ... + canonical_url gerando um cartão externo (app.bsky.embed.external) apontando para o post completo no Trama.
Modo Thread Automática (Fio): fatia o texto nos limites de palavra/parágrafo em múltiplos posts encadeados (app.bsky.feed.post sequenciais usando reply.root e reply.parent com URI + CID de cada parte), gravando todos os segmentos na tabela syndications vinculados ao mesmo entry_id.
Seletor de Destinos (syndicationTargets):
Checkboxes pré-configurados por tipo de postagem (ex.: Nota marca todos por padrão; Artigo marca Jardim + ActivityPub Article + Nostr kind 30023 + card no Bluesky).
Compressão e Preparo de Mídia no Cliente (Zero FFmpeg no Servidor):
Antes de enviar uma foto pelo navegador, o cliente redimensiona/comprime automaticamente via HTML5 <canvas> / OffscreenCanvas caso ultrapasse 950 KB, garantindo compatibilidade imediata com o limite de 1 MB de blob do Bluesky (SPEC-002) sem estourar CPU na Cloudflare Workers (ADR-002).
Visão C — Caixa Unificada de Interações (/admin/inbox)
Resolve o objetivo central do agregador sem a complexidade pesada do Hubzilla:

Stream Único de Notificações: lista cronológica reversa de todas as UniversalReaction recebidas em qualquer protocolo, agrupáveis por postagem original.
Resposta Contextual Inteligente (Smart Reply Routing):
Ao clicar em Responder numa reação vinda do Mastodon, Bluesky, Nostr ou Webmention, o compositor abre já preenchido com entry_type = Reply, in_reply_to apontando para o identificador exato daquele comentário e pré-seleciona automaticamente o protocolo de origem daquela conversa (evitando responder no Nostr a um comentário que só existe no Bluesky).
Moderação Rápida: botões para ocultar localmente uma reação indesejada (spam) ou bloquear um domínio/chave remota no ReactionIngestor.
Visão D — Wizard Click-and-Go & Painel de Saúde (/admin/setup e /admin/settings)
Wizard de Primeiro Acesso (/admin/setup):
Ativado automaticamente na primeira subida via setup_token temporário (ADR-005).
3 passos curtos: (1) Nome, handle e domínio; (2) Criação de Passkey ou senha forte; (3) Chaves Nostr/AP geradas automaticamente com opção de baixar backup do .env/segredos + campo opcional para colar App Password do Bluesky.
Monitor da Fila de Federação (federation_queue):
Mostra status por destino (Publicado, Pendente, Falhou com erro), contagem de tentativas e botão "Reenviar agora".
Gestão de Identidade e Tokens:
Exibe o cartão unificado (acct:handle@dominio, npub1..., did:plc:..., URL do twtxt.txt e feed RSS/Atom) prontos para copiar, além de criação/revogação de tokens Bearer (api_tokens) para apps Micropub e CLI.
3. Suporte PWA e Offline-First (manifest.json + Service Worker)
Rascunhos Locais Resilientes: enquanto você digita no compositor (no celular ou no tablet sem sinal), o texto e metadados são salvos continuamente em IndexedDB local. Se a conexão cair no meio do envio, o rascunho fica retido e sincroniza assim que a rede voltar.
Web Share Target API (/share-target): ao instalar o Trama como PWA no Android, ele aparece no menu nativo "Compartilhar" do sistema — compartilhar um link ou foto de qualquer app abre direto o compositor do Trama já preenchido como Bookmark, Note ou Photo.
4. Contrato da API Interna (/api/v1/*)
Método e Rota
Autenticação
Função
POST /api/v1/entries

Valida UniversalEntry, salva no banco e enfileira destinos na federation_queue.
PUT /api/v1/entries/{id}

Atualiza entrada local e dispara Update nos adapters que suportam edição (AP, Nostr 30023, Jardim).
DELETE /api/v1/entries/{id}

Remove entrada local e dispara Delete nos registros sindicalizados.
POST /api/v1/media

Recebe arquivo binário (ou gera URL pré-assinada R2) e grava via BlobStore.
GET /api/v1/inbox

Retorna stream paginado de UniversalReaction com dados do post pai.
POST /api/v1/queue/retry

Reprocessa itens com falha na federation_queue.
5. Árvore de Decisão e Regras para a Natasha
Se precisar adicionar uma interação visual no painel: usar Web Components nativos ou JS vanilla modular sem introduzir bundler Node.js (webpack/vite) como requisito para compilar o servidor Rust.
Se um anexo de imagem for maior que 1 MB: comprimir no navegador antes do upload para /api/v1/media quando o destino Bluesky estiver marcado, mantendo o código do servidor livre de bibliotecas pesadas de processamento de imagem.
Ao responder a uma interação na Caixa Unificada: aplicar o Roteamento Estrito de Respostas, restringindo o envio ao protocolo de origem da reação mais a gravação local no Jardim.
Ao exceder o limite de caracteres no Bluesky: selecionar explicitamente a politica de overflow no preview do compositor (Cartao de Link ou Thread Automatica encadeada).
