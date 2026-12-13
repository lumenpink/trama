SPEC-001: Adapter Nostr (crates/trama-adapter-nostr)
Status: Especificado
Crate: crates/trama-adapter-nostr
Dependência única interna: trama-core
1. Modelo Mental do Nostr (Sem Federação, Só Eventos e Relays)
Diferente do ActivityPub (onde servidores conversam entre si e guardam estado de seguidores), o Nostr não tem servidores federados nem contas presas a um domínio:

Identidade: é um par de chaves na curva elíptica secp256k1. A chave pública de 32 bytes em hex (exibida em bech32 como npub1...) é o usuário; a chave privada (nsec1...) assina tudo.
Eventos (NIP-01): toda ação (post, artigo, curtida, repost, perfil) é um objeto JSON imutável e auto-autenticado. Qualquer pessoa pode verificar sua autenticidade apenas conferindo o hash SHA-256 e a assinatura Schnorr.
Relays: são servidores WebSocket simples ("burros") que recebem eventos (["EVENT", <json>]) e respondem a consultas por filtro (["REQ", <sub_id>, <filtro>]). Não há entrega garantida nem sincronização automática entre relays: o cliente/adapter faz broadcast para uma lista configurada de relays (ex.: 3 a 5 relays públicos ou próprios).
NIP-05 (Vínculo com Domínio): opcionalmente, o domínio serve GET /.well-known/nostr.json?name=lumen retornando {"names": {"lumen": "<pubkey_hex>"}}, permitindo que clientes exibam @lumen.pink como identificador legível.
2. Anatomia do Evento Nostr (NIP-01)
Todo evento enviado ou recebido tem exatamente 7 campos:n
{
"id": "<sha256_hex_de_64_caracteres>",
"pubkey": "<chave_publica_hex_de_64_caracteres>",
"created_at": 1732287600,
"kind": 1,
"tags": [
["t", "rust"],
["r", "https://lumen.pink/notes/123"]
],
"content": "Texto em Markdown ou plaintext",
"sig": "<assinatura_schnorr_hex_de_128_caracteres>"
}

### Cálculo Determinístico do `id` e Assinatura

1. Montar um array JSON compacto (sem espaços extras, UTF-8 estrito, escaping padrão NIP-01) com 6 elementos:
   `[0, "<pubkey_hex>", <created_at_unix_seconds>, <kind_int>, <tags_array>, "<content_string>"]`
2. Calcular `id = hex(sha256(serializacao_acima))`.
3. Assinar os 32 bytes brutos do `id` com Schnorr (`BIP-340` sobre `secp256k1`) usando a chave privada via trait `Signer` -> gera `sig` (64 bytes = 128 chars hex).

## 3. Mapeamento de Saída (`UniversalEntry` -> Eventos Nostr)

| `UniversalEntry.type` | `kind` Nostr | NIP de Referência | Estrutura de `content` e `tags` |
|---|---|---|---|
| `note`, `photo`, `audio`, `video` | `1` (Short Text Note) | NIP-01, NIP-92 | `content` = texto + URLs de mídia; tags `["imeta", "url ...", "m ...", "alt ..."]`, `["t", "<tag>"]`, `["r", "<canonicalUrl>"]`. |
| `article` | `30023` (Long-form Content) | NIP-23 | Evento endereçável (substituível por slug): `content` = Markdown integral; tags `["d", "<slug>"]`, `["title", "<title>"]`, `["summary", "<summary>"]`, `["published_at", "<unix>"]`, `["t", "<tag>"]`. |
| `reply` | `1` | NIP-10 | Se responder a evento Nostr conhecido: tags `["e", "<root_id>", "", "root"]` e `["e", "<parent_id>", "", "reply"]` + `["p", "<autor_pubkey>"]`. Se responder a URL externa: tag `["r", "<url>"]` + link no texto. |
| `like` | `7` (Reaction) | NIP-25 | `content` = `"+"` (ou emoji); tags `["e", "<target_event_id>"]`, `["p", "<target_pubkey>"]` (exige alvo Nostr mapeado; caso contrário, não emite evento vazio na rede). |
| `repost` | `6` (Repost) ou `16` (Generic Repost) | NIP-18 | `kind 6` se o alvo for `kind 1`; `kind 16` com tag `["k", "<kind_alvo>"]` para outros kinds; `content` = JSON stringificado do evento original (opcional) + tags `["e", "<id>"]`, `["p", "<pubkey>"]`. |
| `bookmark` | `30003` (Bookmark Set) ou `1` com link | NIP-51 / NIP-01 | Para feed público, emite `kind 1` com resumo + URL e tag `["r", "<bookmarkOf>"]`. |
| `event` | `31923` (Time-Based Calendar Event) | NIP-52 | `content` = descrição; tags `["d", "<slug>"]`, `["title", "<title>"]`, `["start", "<unix>"]`, `["end", "<unix>"]`, `["location", "<local>"]`. |
| `review` / `read` | `1985` (Label / Review) ou `1` | NIP-32 / NIP-01 | Emite `kind 1` formatado com nota/título/link canônico para leitura universal em qualquer cliente Nostr. |

### Regra de Identificador Externo (`syndications.external_id`)

* Para eventos imutáveis (`kind 1`, `6`, `7`, `16`): `external_id` = `<event_id_hex>` (64 caracteres).
* Para eventos endereçáveis/editáveis (`kind 30023`, `31923`): salvar o `event_id_hex` atual em `external_id` e a coordenada endereçável `<kind>:<pubkey_hex>:<slug>` em `external_cid` (permitindo resolver tanto referências por tag `e` quanto por tag `a`).

## 4. Pipeline de Entrada (`Relays` -> `UniversalReaction`)

Como o Trama precisa rodar tanto em VPS quanto em Cloudflare Workers (ADR-002), a coleta de reações usa **sessões WebSocket efêmeras** (pull controlado):

1. Conectar aos relays de leitura configurados (ex.: `wss://relay.damus.io`, `wss://nos.lol`, `wss://relay.nostr.band`).
2. Enviar duas assinaturas (`REQ`) por sessão:
   * Filtro A (referências diretas por ID): `{"kinds": [1, 6, 7, 16], "#e": [<lista_event_ids_ativos>], "since": <ultimo_cursor>}`
   * Filtro B (referências a artigos/eventos endereçáveis): `{"kinds": [1, 6, 7, 16], "#a": [<lista_coordenadas_a>], "since": <ultimo_cursor>}`
3. Ler mensagens até receber `["EOSE", "<sub_id>"]` de cada relay (com timeout máximo de 5 segundos por relay) e enviar imediatamente `["CLOSE", "<sub_id>"]`.
4. Para cada evento recebido:
   * Verificar assinatura Schnorr (`sig`) e hash `id` (ADR-004 Estágio 1).
   * Aplicar *Self-Echo Guard* (ignorar se `event.pubkey == minha_pubkey`).
   * Mapear `kind`:
     * `kind 7` -> `ReactionType::Like` (ignorar se `content == "-"`).
     * `kind 6` ou `16` -> `ReactionType::Repost`.
     * `kind 1` com tag `["q", ...]` -> `ReactionType::Quote`.
     * `kind 1` com tag `["e", ...]` ou `["a", ...]` -> `ReactionType::Reply`.
   * Buscar metadados do autor (`kind 0` Metadata) em cache local (TTL 24h) ou em lote único `{"kinds": [0], "authors": [<pubkeys_desconhecidas>]}` antes de fechar o socket.

## 5. Armadilhas e Decisões para a Natasha

* **Nunca re-assinar um evento Nostr editado mantendo o mesmo `id`**: no Nostr, qualquer alteração muda o SHA-256 e gera um novo `id`. Para artigos (`kind 30023`), relays substituem a versão antiga automaticamente desde que `pubkey`, `kind` e tag `["d", "<slug>"]` sejam mantidos iguais.
* **Orçamento de filtro `#e`**: não enviar milhares de IDs antigos num único `REQ` (relays rejeitam filtros gigantes). Manter janela ativa das últimas 72h com polling frequente e rotacionar posts antigos em lotes de no máximo 50 IDs por ciclo.
* **NIP-05 não é autenticação**: `/.well-known/nostr.json` serve apenas para descoberta legível; a autoridade real sobre as postagens continua sendo exclusivamente a chave `secp256k1`.
