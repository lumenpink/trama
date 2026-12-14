# Laudo da release 0.1.0 — primeira fatia (ticket #14)

Estado: **preparada e provada localmente; aguardando o merge final
aprovado para a tag `v0.1.0`.** Este PR vai empilhado sobre o PR do #13;
a tag NÃO foi criada — ela sai do merge, pelo procedimento no fim
deste laudo.

## O critério da meta #2, e o que "real" significa aqui

Critério: primeiro post real publicado, primeira reação real agregada,
release etiquetada.

Deploy em domínio público é passo da operadora (a infraestrutura é
dela; este repo não toca nela). Então "real" nesta fatia foi provado
assim: **duas instâncias Trama completas, rodando de verdade ao mesmo
tempo, conversando pelos protocolos da fatia** — banco em arquivo,
identidade gerada pelo setup de cada uma (RSA próprio), servidor HTTP
real em portas distintas, compositor web real, inbox real, fetcher
real. Nenhuma fixture de assinatura: quem assina e quem verifica são as
duas instâncias. Federação com a internet **não** é afirmada em lugar
nenhum deste laudo.

A prova é executável e repetível:

```sh
cargo test --test release_e2e -- --nocapture
# duas_instancias_trama_conversam_de_verdade
```

## Como a prova contorna o anti-SSRF sem abrir brecha

O fetcher de produção bloqueia IP privado, e as duas instâncias moram
em `127.0.0.1` (portas diferentes, `base_url` configurável no setup).
A prova injeta `GuardedFetcher::for_tests` — a mesma allowlist exata
(IP+porta) dos testes do #7/#9 — apontando cada instância só para o
endereço da outra. O binário de produção usa `GuardedFetcher::new`
(allowlist vazia) e nenhum caminho de configuração liga a allowlist
fora de teste. A guarda não foi afrouxada; o transporte entre as duas
instâncias é HTTP real, com assinatura verificada dos dois lados.

## O que trocou de verdade (evidência da execução)

Execução de 2026-12-13, teste verde em ~22 s (após a correção abaixo):

1. **Post pela A**: login + compositor web da instância A publicam a
   nota "Primeiro post real do Trama: no ar, federando."; a página
   canônica pública da A serve o post (200, `text/html`, h-entry).
2. **B segue A**: o `Follow` da B sai pela fila de entrega real da B,
   assinado com a chave RSA da B; o inbox da A busca o documento de
   actor servido pela B, verifica a assinatura e grava a B como
   seguidora `accepted`; o `Accept` assinado da A volta e a inbox da B
   o registra em `ap_processed_activities`.
3. **Like da B via ActivityPub**: a B cria a entrada `like` no próprio
   compositor; a atividade `Like` montada pelo adapter da B é entregue
   assinada ao inbox da A, que a agrega como reação
   `activity_pub/like` (diário de ingestão da A: `stored`).
4. **Resposta da B via webmention**: a B publica a entrada `reply` no
   compositor; a saída IndieWeb descobre o endpoint na página real da
   A e envia a webmention; a A busca a página real da B, confirma o
   `u-in-reply-to` e agrega `indie_web/reply`. (A entrada `like` da B
   também gerou webmention, agregada como `indie_web/like` — dedup é
   por protocolo, como desenhado.)
5. **Página da A mostra as reações**: o HTML canônico do post contém a
   resposta da B e os contadores das reações agregadas.

Resumo impresso pela prova:

```
E2E release 0.1.0: post=http://127.0.0.1:<portaA>/notes/primeiro-post-real-do-trama-no-ar-federando
reações=IndieWeb/Like; ActivityPub/Like; IndieWeb/Reply (todas da instância B)
```

## Bug real achado pela prova (e corrigido neste PR)

A primeira execução falhou no elo 4 — e era bug do Trama, não da
prova: a comparação de "própria casa" no webmention usava **só o
host**, ignorando a porta. Duas instâncias no mesmo host em portas
diferentes (ou serviços vizinhos no mesmo host) eram tratadas como a
mesma casa: a saída nem enfileirava a menção e a entrada a
classificaria como auto-eco. Correção: comparação por **autoridade**
(host + porta efetiva) em `outbound_targets` (adapter IndieWeb) e no
anti-eco de entrada (`trama-server`), com `authority_of` exportada
pelo adapter. Testes antigos de webmention seguem verdes sem edição.
É o segundo bug que só aparece com o sistema inteiro conversando — o
primeiro foi o `Host` assinado sem porta, no #9.

## Lacunas declaradas (não simuladas)

- **Seguir e interagir com remoto não têm interface na 0.1.0.** A
  entrega ActivityPub de publicação vai para as seguidoras; não há
  "seguir actor remoto" nem "curtir post remoto" no cliente. Nos
  elos 2 e 3, quem escolheu o destinatário (a inbox da A) foi o
  procedimento de prova, usando fila, adapter e assinador reais da B
  (o mesmo `enqueue_accept` + `process_ap_due` do `Accept`). Tudo o
  que cruzou a rede foi montado, assinado, verificado e agregado pelo
  código de produção das duas instâncias. Fechar essa lacuna é
  candidata natural à próxima fatia — sem ticket aberto neste laudo.
- **A Create do post da A não foi entregue à B como "post recebido"**:
  sem seguidora na hora da publicação e sem caixa de "posts de quem
  sigo" na fatia, não há o que provar ali; o caminho de entrega para
  seguidoras está provado pelos elos 2 e 3 e pelos testes do #9.
- **HTTPS/SNI reais** seguem sem exercício (transporte local é HTTP);
  a primeira federação pública é o teste deles.

## Preparação da release

- `VERSION` = `0.1.0`; `[workspace.package] version = "0.1.0"` e todos
  os crates com `version.workspace = true` (conferido crate a crate).
- `CHANGELOG.md`: seção `[0.1.0]` cobrindo #3–#13 e este ticket.
- `README.md`: como rodar em poucas linhas + `docs/OPERACAO.md`
  (setup, servidor, variáveis, proxy reverso genérico, backup de
  banco + mídia + segredos).
- Validação completa: `cargo test --workspace`, `clippy --all-targets
  -- -D warnings` e `fmt --check` — resultados no corpo do PR.

## Procedimento da tag (executar após o merge final aprovado)

1. Com a pilha mergeada na `main`, conferir `VERSION` e
   `[workspace.package] version` em `0.1.0`.
2. Fechar o ticket #14 pelo ciclo GOST (`cccp close` com este laudo
   resumido) e a meta #2.
3. Criar e empurrar a tag anotada `v0.1.0` apontando para o commit do
   merge na `main` (via `cccp`/gossnab, conforme o perfil Lilya).
4. Publicar as notas da release a partir da seção `[0.1.0]` do
   CHANGELOG.

## O que falta para a release ser pública de fato (passos da operadora)

1. Aprovar e mergear a pilha de PRs (#22, #23, #24, #25 e este).
2. Tag `v0.1.0` pelo procedimento acima.
3. Deploy: apontar o domínio público para o binário (proxy reverso +
   TLS na infraestrutura dela), rodar o setup de identidade com a
   `TRAMA_BASE_URL` pública final e subir o servidor.
4. Primeiro post público pela interface e primeira reação de uma
   instância externa — aí o critério da meta #2 se fecha no sentido
   pleno, e as incertezas declaradas desde o #5 (compatibilidade RSA
   com instâncias reais, SNI com pinning) ganham resposta.
