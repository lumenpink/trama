SPEC-004: Adapter IndieWeb (crates/trama-adapter-indieweb)
Status: Especificado
Crate: crates/trama-adapter-indieweb
Dependência única interna: trama-core
1. Modelo Mental da IndieWeb (Web Aberta, Microformats2 e POSSE)
A IndieWeb parte da premissa de que seu próprio domínio (https://lumen.pink) é a sua identidade e o seu lugar principal de publicação (POSSE: Publish on Own Site, Syndicate Elsewhere):

Microformats2 (mf2): em vez de depender de APIs proprietárias ou schemas pesados em JSON-LD para leitura pública, o HTML das páginas usa classes semânticas simples (h-entry, h-card, h-event, h-cite, p-name, p-summary, e-content, u-url, u-in-reply-to, u-like-of, u-repost-of, u-bookmark-of, p-rsvp, p-location, p-category, u-syndication).
Micropub: protocolo HTTP padrão (W3C) para clientes externos (apps móveis, scripts CLI, editores) criarem, atualizar ou excluírem posts no seu site enviando JSON ou multipart/form-data com token Bearer (ADR-005).
Webmention: protocolo HTTP padrão (W3C) de notificação entre URLs na web. Quando um post seu cita, responde, curte ou reposta uma URL externa, seu servidor envia um POST para o endpoint de Webmention da URL de destino. Quando alguém na web publica algo apontando para uma URL sua, o servidor dessa pessoa envia um POST (source e target) para o seu endpoint /webmention.
2. Post Type Discovery (Localizado no Adapter IndieWeb)
Conforme o ADR-003, o algoritmo de Post Type Discovery fica dentro de crates/trama-adapter-indieweb (nunca no trama-core), convertendo payloads de entrada (Micropub ou h-entry parseado) para o enum EntryType já tipado do UniversalEntry:

Presença de rsvp (p-rsvp): se houver valor yes, no, maybe ou interested (e geralmente in-reply-to) -> EntryType::Rsvp (rsvpStatus preenchido).
Presença de in-reply-to (u-in-reply-to): se não for rsvp -> EntryType::Reply (inReplyTo preenchido).
Presença de like-of (u-like-of): se não houver corpo textual relevante e houver like-of -> EntryType::Like (likeOf preenchido).
Presença de repost-of (u-repost-of): se houver repost-of -> EntryType::Repost (repostOf preenchido).
Presença de bookmark-of (u-bookmark-of): se houver bookmark-of -> EntryType::Bookmark (bookmarkOf preenchido).
Presença de read-of / listen-of / watch-of / checkin: mapeia respectivamente para EntryType::Read, EntryType::Listen, EntryType::Watch ou EntryType::Checkin.
Presença de name (p-name) sem ser nota curta: se tiver título explícito distinto do início do conteúdo e corpo longo -> EntryType::Article (ou EntryType::Event se contiver start / dt-start).
Fallback padrão: micro-postagem sem título formal -> EntryType::Note.
3. Mapeamento de Saída (UniversalEntry -> Micropub JSON e HTML mf2)
Campo UniversalEntry
Propriedade Micropub (JSON)
Classe HTML Microformats2 (mf2)
Raiz da entrada
type: ["h-entry"]
class="h-entry"
title
properties.name: ["..."]
class="p-name"
summary
properties.summary: ["..."]
class="p-summary"
body (convertido de Markdown)
properties.content: [{ "html": "..." }]
class="e-content"
published_at
properties.published: ["..."]
<time class="dt-published" datetime="...">
canonical_url
properties.url: ["..."]
<a class="u-url" href="...">
attachments (photo / audio / video)
properties.photo / audio / video
<img class="u-photo" src="..." alt="..."> / <audio class="u-audio" ...>
taxonomy.tags
properties.category: ["..."]
<a class="p-category" href="/tags/...">
interaction.in_reply_to
properties["in-reply-to"]: ["..."]
<a class="u-in-reply-to" href="...">
interaction.like_of
properties["like-of"]: ["..."]
<a class="u-like-of" href="...">
interaction.repost_of
properties["repost-of"]: ["..."]
<a class="u-repost-of" href="...">
interaction.bookmark_of
properties["bookmark-of"]: ["..."]
<a class="u-bookmark-of" href="...">
interaction.rsvp_status
properties["rsvp"]: ["yes|no|maybe|interested"]
<data class="p-rsvp" value="...">
location
properties.location: [{ "type": ["h-card"], ... }]
<span class="p-location h-card">
taxonomy.syndication
properties.syndication: ["..."]
<a class="u-syndication" rel="syndication" href="...">
4. Fluxo de Webmentions (Saída e Entrada -> UniversalReaction)
Webmention de Saída (Outbound)
Quando uma entrada local é publicada/sindicalizada, o adapter extrai URLs de destino de interaction (in_reply_to, like_of, repost_of, bookmark_of, read_of, listen_of, watch_of) e links relevantes no corpo.
Para cada URL alvo (respeitando anti-SSRF do ADR-004):
Faz GET ou HEAD na URL alvo para descobrir o endpoint de Webmention via cabeçalho HTTP Link: <...>; rel="webmention" ou tag HTML <link rel="webmention" href="..."> / <a rel="webmention" href="...">.
Se encontrado, envia POST (application/x-www-form-urlencoded) com source={entry.canonical_url} e target={alvo_url}.
Webmention de Entrada (Inbound -> UniversalReaction)
Endpoint POST /webmention recebe source e target (validando que ambos são URLs http/https válidas e que target pertence ao domínio da instância).
Enfileira verificação assíncrona (respeitando limite de 512 KB, timeout de 5s e bloqueio de IPs privados/loopback conforme ADR-004).
Faz GET em source e parseia microformats2 (mf2):
Verifica se há referência explícita a target (em u-in-reply-to, u-like-of, u-repost-of, u-bookmark-of ou a[href]). Se não houver link real para target, descarta.
Mapeia para ReactionType:
u-like-of -> ReactionType::Like
u-repost-of -> ReactionType::Repost
u-in-reply-to -> ReactionType::Reply
u-bookmark-of -> ReactionType::Bookmark
Menção/citação genérica -> ReactionType::Reply (ou Quote).
Persiste via ReactionIngestor com protocol = "webmention" e external_id = source_url (permitindo re-verificação e remoção em caso de 410 Gone).
5. Armadilhas e Decisões para a Natasha
Não confiar cegamente no POST /webmention: qualquer pessoa pode mandar um POST apontando um source falso para o seu endpoint. A reação só é válida após o servidor buscar source por fora e confirmar o link para target.
Evitar eco de comentários na página pública: ao renderizar reactions no HTML da postagem, usar marcação de comentário (u-comment h-cite), nunca repetir h-entry de nível superior para reações de terceiros (ADR-004).
Resolução de URLs relativas em source: ao inspecionar o HTML de source em uma Webmention, resolver href relativo contra a URL base de source antes de comparar com target.

## 6. Estado de implementação (ticket #7, 2026-12-13)

Webmention entrada e saída implementados. Divergências conscientes desta
spec, registradas para a Natasha: o protocolo gravado é `indie_web` (nome
canônico do core), não `webmention`; menção genérica vira
`ReactionType::Mention` e `p-rsvp` vira `ReactionType::Rsvp`, em vez de
achatar tudo em reply/quote; timeout de fetch é 10s (spec dizia 5s) com o
mesmo teto de 512 KB. Anti-SSRF: conexão pinada no IP validado, todos os
IPs do DNS validados, redirect revalidado salto a salto, proxy de ambiente
desligado. Tombstone de menção removida é permanente: link de volta não
ressuscita a reação (decisão herdada do ticket #4).
