# ADR-007: Multiusuário por domínio — um banco e uma pasta por tenant

Status: Aceito
Data: 2026-12-15

## Contexto

A IndieWeb é orientada a domínio: a identidade é o domínio. O `me` do
IndieAuth é uma URL, o actor do ActivityPub mora num domínio, a página
canônica mora num domínio. No desenho original do Trama, porém, três
coisas estavam confundidas numa só: **processo, domínio e pessoa**. Uma
instalação servia um domínio só, e “usuária” na prática significava
“uma stack inteira”.

Isso cobrou preço em dois lugares concretos:

- A Blau, agente de IA a serviço da Lumen, precisa de identidade própria
  (`blau.2lp.in`, decisão registrada no ticket #44): o IndieLogin não se
  faz com token — a aprovação no authorize é interativa da dona do
  domínio — e deter a senha da Lumen está vetado por desenho. Identidade
  própria pedia domínio próprio.
- Com uma stack por domínio, cada domínio novo multiplicava a operação:
  deploy separado, atualização separada, e o Kombinat precisaria
  aprender a atualizar várias frentes de serviço de um mesmo app
  (kombinat#56) só para manter duas instâncias do mesmo binário em dia.

O desenho completo foi discutido e aprovado pela Lumen em 2026-12-15 e
está no ticket #50; este ADR é o registro permanente da decisão.

## Decisões

1. **Multiusuário por domínio.** Um único processo do Trama serve N
   domínios. Cada domínio é um *tenant*: uma instância lógica completa,
   com ator, chaves, posts, reações, moderação e painel próprios.
   Processo, domínio e pessoa voltam a ser três coisas separadas.
2. **Um banco por tenant, dentro da pasta do domínio.** O layout em
   disco, no espírito maildir, é:

   ```text
   tenants/
     <domínio>/
       trama.db      (SQLite só deste domínio)
       media/        (mídia só deste domínio)
       secrets/      (chaves e segredos, 0700)
       tenant.toml   (handle, nome, configurações do domínio)
   ```

   Nada de banco comum com coluna de tenant: é lá que vazamento entre
   pessoas nasce.
3. **A pasta do tenant é a unidade portável.** Copiar a pasta é migrar
   a pessoa inteira (banco + mídia + segredos) para outro host ou
   processo; importar uma pessoa é colocar a pasta no lugar e apontar
   o domínio. Portabilidade é requisito, não efeito colateral — e é o
   que torna a escolha de implantação reversível.
4. **Resolução de tenant pelo domínio (Host) da requisição.** Domínio
   desconhecido é 404 nomeado, sem cair em tenant padrão. Tudo que
   derivava de uma base URL única da instância (URLs canônicas, issuer
   IndieAuth, ator, WebFinger, feeds, endpoints anunciados) passa a
   derivar do tenant. Painel, login, sessões, tokens, IndieAuth e
   Micropub funcionam por tenant, sem noção dos outros.
5. **Blocklist e moderação por tenant.** Cada domínio, suas regras.
   Limites (como cota de disco de mídia) são configuração do tenant,
   não do processo.
6. **Implantação padrão: condomínio.** O modo normal de operar é o
   processo compartilhado servindo os domínios da casa — o
   `blau.2lp.in` nasce como tenant do processo que já serve o
   `trama.2lp.in`. O modo um processo por domínio continua suportado
   pelo mesmo binário e pelo mesmo layout, como escolha de implantação
   para quando a confiança pedida for isolamento físico; graças à
   decisão 3, mudar de um modo ao outro é copiar uma pasta.
7. **Fronteira anti-overengineering (decisão expressa da Lumen).**
   Nenhuma fila nova, nenhum escalonador, nenhum pool de workers. As
   filas que já existem (federação, webmention, ingestão) vivem dentro
   do banco de cada tenant; os laços de fundo apenas iteram os
   tenants, um de cada vez, reusando a lógica atual por instância.
   Paralelismo entre tenants não é requisito. Qualquer coisa além
   disso precisa de problema real observado, não de antecipação.

## Alternativas consideradas e rejeitadas

- **Instância separada por pessoa como único modo** (o desenho
  original): rejeitada como *único* modo porque multiplica a operação
  por domínio e transformava “pessoa nova” em “stack nova”. Segue
  possível como implantação (decisão 6), não como arquitetura.
- **Banco único com coluna de tenant:** rejeitado. O isolamento viraria
  uma cláusula `WHERE` a ser lembrada em cada consulta, e a unidade de
  backup/migração deixaria de ser a pessoa.
- **Blocklist global presumida:** rejeitada como presunção. Moderação
  compartilhada entre domínios pode até existir um dia, mas como
  decisão separada e explícita, nunca como padrão silencioso — cada
  domínio responde pelas próprias regras.

## Consequências e árvore de decisão para a Natasha

- Uma release atualiza o processo inteiro de uma vez: todos os
  domínios do condomínio sobem juntos, e o problema de manter várias
  stacks do mesmo binário em dia some pela raiz (o kombinat#56 perde a
  urgência; segue útil para processos separados).
- O raio de dano de uma release ruim é o processo inteiro. Mitigação
  futura possível (ativação escalonada por tenant) fica fora deste
  desenho até haver problema real pedindo.
- A trava de escrita do SQLite é por arquivo, então N bancos pequenos
  são N travas independentes: as escritas de um tenant não bloqueiam
  as dos outros, e um tenant pesado não segura a casa inteira. O ganho
  de concorrência vem de graça do banco por arquivo — dentro de um
  tenant segue um escritor por vez, folgado nesta escala; CPU e
  memória do processo continuam compartilhadas.
- O isolamento entre tenants do mesmo processo é disciplina de código,
  não física. Onde a confiança exigir isolamento físico, a resposta é
  processo separado com o mesmo binário (decisão 6), não um desenho
  novo.
- Se um domínio precisar sair do condomínio (ou entrar nele): copia-se
  a pasta do tenant e aponta-se o domínio. Nenhuma migração de dados é
  necessária em nenhum dos sentidos.
- Desdobramento em tickets de implementação: #51 (layout de pastas e
  um banco por tenant), #52 (resolução de tenant pelo Host), #53
  (laços de fundo iterando tenants) e #54 (CLI de gestão de tenants).
  O deploy do `blau.2lp.in` como tenant corre pelo tulipa-infra#143.
  O ADR-006 continua valendo; este ADR o complementa no ponto
  “instância”, sem superseded.
