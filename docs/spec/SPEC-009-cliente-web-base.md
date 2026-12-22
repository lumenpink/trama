# SPEC-009: Cliente web base da operadora (ticket #11)

Status: Implementado nesta fatia
Base: empilhada sobre o PR #22 (ticket #10) — a caixa unificada e o reply
routing são consumidos daqui, não reimplementados.

Cliente base do ADR-006: HTML renderizado no servidor, sem framework JS,
sem build Node, sem PWA offline (SPEC-007 fica como horizonte; o que vale
aqui é esta spec). Só a operadora usa — single-tenant.

## Rotas

Públicas (já existiam): `/`, `/{colecao}/{slug}`, feeds, webmention,
ActivityPub. Novas, todas sob `/admin`:

- `GET /admin/login` e `POST /admin/login` — senha da operadora.
- `POST /admin/logout`.
- `GET /admin` — painel: entradas recentes (com visibilidade e rascunho),
  atalhos para compor, caixa e saúde.
- `GET /admin/compose` e `POST /admin/compose` — compositor dos 7 tipos.
- `GET /admin/entries/{slug}/edit`, `POST /admin/entries/{slug}/edit`.
- `POST /admin/entries/{slug}/delete` — exclusão com confirmação na tela
  de edição (campo de confirmação + CSRF), nunca por GET.
- `GET /admin/inbox` — caixa unificada geral (todas as entradas), com
  filtro por protocolo (`?protocol=activity_pub|indie_web|...`).
- `GET /admin/inbox/{entry_id}` — caixa de uma entrada, via
  `unified_inbox` do #10.
- `POST /admin/reactions/{reaction_id}/reply` — responder reação.
- `POST /admin/reactions/{reaction_id}/delete` — tombstone da reação.
- `GET /admin/health` — saúde da federação.
- `POST /admin/queue/{id}/retry` — reenvio manual de item falho/morto.

Sem sessão válida, qualquer `/admin*` (exceto o login) redireciona para
`/admin/login`. Sem segredo de sessão configurado (`TRAMA_SECRETS_DIR`) ou
sem senha definida, o painel responde 503: cliente desligado é falha
fechada, não login aberto.

## Autenticação

- Senha conferida com `verify_password` (Argon2id, #5). O servidor nunca
  vê nem guarda a senha além da requisição.
- Sessão: primitiva `SessionSigner` do #5 (HMAC-SHA256), cookie
  `trama_session` HttpOnly, SameSite=Lax, expiração de 24h carimbada no
  próprio token. `Secure` é emitido quando a `base_url` do perfil é
  https. Logout limpa o cookie; a sessão é stateless, então logout não
  revoga o token em si — rotacionar o arquivo de segredo de sessão é o
  botão de pânico (documentado no #5).
- CSRF: ações autenticadas exigem token derivado da sessão
  (`SessionSigner::csrf_token`, HMAC sobre a sessão — nada novo guardado).
  O login, que ainda não tem sessão, usa double-submit cookie.
- Rate limit de login: 5 falhas em 10 minutos por instância bloqueiam
  novas tentativas até a janela escoar (contador em memória; single-tenant
  não pede tabela nova).

## Compositor e publicação

- Tipos: note, article, photo, reply, like, repost, bookmark — validados
  pelo `EntryValidator` do core; erro de validação volta para o formulário
  com a mensagem, sem gravar nada.
- Campos: título, resumo, corpo em Markdown, tags (vírgula), alvo da
  interação conforme o tipo, URL+alt de foto, visibilidade e destino.
- **Rascunho**: visibilidade `private` + `extensions.draft = true`.
  Rascunho não tem página pública (private já responde 404), não entra em
  feed/outbox e não enfileira saída nenhuma. Publicar o rascunho é editar
  escolhendo outra visibilidade. Não há estado novo no modelo: rascunho é
  convenção do cliente sobre o que já existe.
- **Foto**: anexo por URL + texto alternativo obrigatório (o validador já
  exige). Upload de arquivo, resize e EXIF são o pipeline de mídia do
  ticket #12 — não se inventa pipeline aqui.
- **Slug**: derivado de título/corpo, mas só da **primeira frase/linha**
  — a derivação corta no primeiro `.` ou no primeiro enter, o resto do
  texto não entra no endereço. A transliteração é por decomposição
  Unicode (NFD) com as marcas combinantes removidas, então letra
  acentuada vira seu correlato ASCII (á→a, ç→c, ã→a, é→e, õ→o) em vez
  de virar separador e mutilar a palavra; o restante não-alfanumérico
  vira `-`, com separadores repetidos colapsados e pontas aparadas.
  Kebab ASCII, com sufixo numérico em colisão; estável na edição (a
  URL canônica não muda ao editar) e endereço já publicado nunca muda
  — a regra vale pra derivação nova (#80).
- **Publicar** (não rascunho): grava, enfileira webmention de saída
  (`enqueue_outbound`, #7) e, quando a entrada federa, a entrega
  ActivityPub (`entry_activity` + `enqueue_entry_delivery`, #8/#9).
  Checkboxes de destino do corpo do ticket: IndieWeb sai sempre que há
  alvo externo; ActivityPub só quando a visibilidade federa — os
  checkboxes viram a própria visibilidade + o comportamento dos adapters,
  sem flag paralela que o modelo não conhece.
- **Editar** entrada publicada: grava com `updated_at` e enfileira
  `Update` AP; webmention de saída é reenfileirado (a fila deduplica).
- **Excluir**: confirmação explícita, soft delete do storage (tombstone
  local) e `Delete` AP enfileirado com o Tombstone do adapter. A atividade
  é montada antes do soft delete, a partir da entrada ainda viva.

## Caixa de reações e reply routing

- A caixa consome `unified_inbox` (#10) por entrada e a consulta geral do
  storage (`recent_reaction_records`) para a visão de todas as entradas.
- Responder uma reação grava uma entrada `reply` local com
  `in_reply_to` = identificador externo da reação e chama **só**
  `enqueue_reply` (#10): a resposta sai exclusivamente pela rede de
  origem (webmention para IndieWeb, entrega AP na inbox pessoal para
  ActivityPub). O caminho genérico de publicação (WM + AP juntos) **não**
  é usado aqui — usá-lo cruzaria a rede, que é exatamente o que a regra
  da Lumen proíbe.
- Apagar reação usa `delete_reaction_at`: vira tombstone, não some do
  banco, e não ressuscita na próxima ingestão.

## Saúde da federação

Página `/admin/health`: contadores da `federation_queue` por estado,
itens recentes com destino, tentativas e último erro, retry manual de
item falho/morto (`retry_queue_item`: volta a `pending` com
`next_retry_at = agora`, sem mexer em tentativas anteriores além do
histórico), contagem de seguidoras por estado e os últimos itens do
diário de ingestão (`reaction_ingest_log`, #10).

Consultas novas no storage, todas de leitura exceto o retry:
`queue_recent`, `queue_counts`, `retry_queue_item`,
`recent_reaction_records`, `reaction_record_by_id`, `ingest_audit_recent`.

## Acessibilidade e forma

HTML simples e legível, formulários server-side, `label` em todo campo,
foco visível pelo padrão do navegador, nenhuma animação, nenhum
JavaScript. CSS mínimo inline só para legibilidade (fonte do sistema,
largura de leitura); tema é trabalho futuro declarado.
