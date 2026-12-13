SPEC-003: Adapter Twtxt & Extensões Yarn.social (crates/trama-adapter-twtxt)
Status: Especificado (Atualizado com extensões Yarn.social)
Crate: crates/trama-adapter-twtxt
Dependência única interna: trama-core
1. Modelo Mental: Twtxt Clássico + Extensões Yarn.social
O Twtxt puro é um arquivo de texto plano append-only (<timestamp>\t<texto>). O ecossistema Yarn.social (twtxt estendido) resolveu as duas maiores lacunas do formato original sem quebrar compatibilidade retroativa com leitores simples:
Identificação determinística de posts (Twt Hash): cada linha ganha um hash curto calculated sobre (url_do_feed, timestamp_rfc3339, texto_da_linha) usando BLAKE2b-256 truncado e codificado em Base32 (7 caracteres em minúsculas, ex.: a1b2c3d).
Threads, Respostas e Menções estruturadas:
Menção: @<nick https://exemplo.org/twtxt.txt>
Resposta direta (Reply): (#<twt_hash>) @<nick https://exemplo.org/twtxt.txt> texto da resposta
Metadados de cabeçalho no topo do arquivo (# nick = ..., # url = ..., # avatar = ..., # description = ..., # following = nick url).
2. Regras Estritas de Formatação e Cálculo do Hash Yarn
Sanitização de linha:
Substituir \t por espaço simples ().
No padrão Yarn, quebras de linha dentro de um post são representadas pela sequência literal \u2028 (Line Separator) ou convertidas em espaço simples, garantindo que a entrada física no arquivo .txt continue ocupando exatamente uma linha (\n).
Timestamp: UTC RFC 3339 (YYYY-MM-DDTHH:MM:SSZ).
Cálculo do Hash Yarn (external_id):
Entrada: "{feed_url}\n{timestamp}\n{texto_da_linha}"
Hash: BLAKE2b-256 -> primeiros bytes codificados em Base32 sem padding em minúsculas (7 chars, ex.: xyz1234).
Valor gravado em syndications.external_id: <feed_url>#<twt_hash> (e external_cid = <twt_hash>), permitindo resolver respostas (#<twt_hash>) de volta para o UniversalEntry exato.
3. Mapeamento de Saída (UniversalEntry -> Twtxt / Yarn)
UniversalEntry.type
Formato Gerado na Linha
Exemplo de Linha Gerada
note
Texto plano (com \u2028 para parágrafos ou espaço simples) + hashtags #tag.
2026-11-22T16:15:00Z\tTestando o Trama com #rust e #twtxt.
article
Título + resumo curto + canonical_url (evita despejar artigos longos em uma única linha).
2026-11-22T16:15:00Z\tArtigo: Modelo canônico no Trama — https://lumen.pink/articles/modelo-canonico
photo, audio, video
Legenda + link Markdown/URL direta da mídia (![](url) suportado no Yarn) ou canonical_url.
2026-11-22T16:15:00Z\tMicro-pond no quintal ![](https://lumen.pink/media/pond.jpg)
reply
Se responder a twt com hash conhecido: (#<hash>) @<nick <feed_url>> <texto>. Se responder a URL web externa: Em resposta a <url>: <texto>.
2026-11-22T16:15:00Z\t(#a1b2c3d) @maria https://maria.org/twtxt.txt Faz total sentido!
like, repost, bookmark
Ação sintética + referência (#<hash>) (quando alvo for Twtxt/Yarn) ou URL alvo.
2026-11-22T16:15:00Z\tCurtiu (#a1b2c3d) https://maria.org/twtxt.txt
event, review, read
Resumo curto + canonical_url.
2026-11-22T16:15:00Z\tLendo: Pedagogia da Autonomia — https://lumen.pink/reads/pedagogia-da-autonomia
4. Pipeline de Backfeed / Entrada (Feeds + Agregador Yarn -> UniversalReaction)
O backfeed no Twtxt/Yarn funciona via pull periódico em duas fontes complementares (respeitando o orçamento de CPU/rede do ADR-004):
Fonte A — Polling direto dos feeds seguidos / conhecidos:
O Trama mantém uma lista de URLs de twtxt.txt (importados da lista de following ou descobertos via cabeçalho # following = ... de feeds monitorados).
Faz HTTP GET condicional (If-None-Match / ETag e If-Modified-Since para economizar banda e retornar 304 Not Modified quando não houver novidades).
Para cada linha nova, calcula o twt_hash do autor remoto e verifica se o texto contém:
Referência explícita (#<meu_twt_hash>) -> resolve meu_twt_hash na tabela syndications (protocol = 'twtxt', external_cid = <meu_twt_hash>) -> mapeia como ReactionType::Reply!
Menção direta @<meu_nick <minha_feed_url>> ou link para canonical_url de um post -> mapeia como ReactionType::Reply ou Quote vinculado à entrada correspondente.
Fonte B — Consulta a Agregadores Ativos / Pods Yarn (Registry & Search API):
Pods Yarn expõem endpoints de busca/descoberta por hash ou menção (ex.: busca por #<meu_twt_hash> ou URL do feed), permitindo capturar respostas de pessoas que não estão na sua lista direta de following.
Os resultados retornados pelo pod agregador passam pela mesma verificação de hash e Self-Echo Guard (ADR-004) antes de entrar na tabela reactions.
Deduplicação e Identificador de Reação
protocol: 'twtxt'
external_id: <remote_feed_url>#<remote_twt_hash>
Garante idempotência total mesmo que o mesmo twt seja descoberto primeiro pelo pod agregador e depois no polling direto do feed do autor.
5. Armadilhas e Decisões para a Natasha
Semântica imutável de linha para preservação de hash: no Yarn, o hash (#a1b2c3d) depende dos bytes exatos de feed_url, timestamp e texto. Nunca reformatar retrospectivamente o texto ou timestamp de linhas antigas já publicadas no twtxt.txt, ou todas as respostas externas que apontam para o hash antigo perderão o vínculo.
Uso obrigatório de ETag / If-Modified-Since no polling: fazer download completo de dezenas de arquivos twtxt.txt sem cabeçalhos condicionais desperdiça banda na OCI e estoura subrequests na Cloudflare.
Compatibilidade retroativa garantida: ao usar \u2028 para quebras internas e manter <timestamp>\t<texto> por linha, o arquivo gerado pelo Trama funciona perfeitamente tanto em clientes Yarn modernos (com threads, imagens inline e hashes) quanto no script awk/grep mais minimalista de 2016.
6. Árvore de Decisão e Regras para a Natasha
Para garantir a execução correta da implementação em Rust dentro da crate trama-adapter-twtxt, a seguinte lógica de processamento deve ser respeitada:

[Processar Entrada / Saída Twtxt-Yarn]
        │

        ├── Fluxo de Saída (UniversalEntry --> Linha Twtxt + Yarn Hash)

        │     ├── Visibilidade != "public"? ──► IGNOAR (Retorna Ok(None))

        │     └── Visibilidade == "public"

        │             ├── 1. Sanitizar: '\t' ──► ' ', quebras internas ──► '\u2028' ou ' '

        │             ├── 2. Formatar Timestamp UTC RFC 3339 (YYYY-MM-DDTHH:MM:SSZ)

        │             ├── 3. Gerar Hash Yarn: BLAKE2b-256("{url}\n{ts}\n{text}") ──► Base32 (7 chars)

        │             ├── 4. Formatar Linha: note/photo/reply/etc (incluir (#hash) e @mentions)

        │             └── 5. Gravar external_id = "<feed_url>#<hash>" e external_cid = "<hash>"

        │

        └── Fluxo de Entrada / Backfeed (Polling Feeds + Pod Agregador Yarn)

              ├── 1. Executar HTTP GET condicional (ETag / If-Modified-Since)

              ├── 2. Para cada nova linha: calcular twt_hash remoto

              ├── 3. Buscar (#meu_hash) ou @mention/link nas linhas lidas

              ├── 4. Se encontrar match: resolver UniversalEntry alvo via `syndications`

              └── 5. Salvar UniversalReaction deduplicando por `("twtxt", "<remote_url>#<remote_hash>")`
