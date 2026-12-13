ADR-001: Entidade Canônica (UniversalEntry), Reações Normalizadas (UniversalReaction) e Rejeição de Proxy Monolítico
Status: Aceito
Data: 2026-11-22
Contexto
Manter contas e instâncias isoladas para cada protocolo ou aplicação gera fragmentação de identidade e duplicação de esforço. Por outro lado, colocar um proxy reverso monolítico na frente de múltiplas instâncias prontas para reescrever assinaturas HTTP, remapear IDs e unificar coleções em tempo real cria acoplamento frágil, problemas de validação criptográfica e inconsistência de estado.
Decisão
Fonte única de verdade local (UniversalEntry): cada publicação nasce como um registro canônico agnóstico em Markdown (CommonMark) com type, visibility, taxonomy, interaction, location, attachments e federationPointers / syndication.
Adapters de borda em vez de proxy reescritor: cada protocolo (ActivityPub, IndieWeb/Webmention, Nostr, Bluesky/ATProto, Twxtt e Jardim Digital) traduz a entrada canônica para seu formato nativo na saída (POSSE) e coleta reações na entrada.
Agregação normalizada (UniversalReaction): likes, replies, reposts, quotes e bookmarks convergem para uma estrutura úpica vinculada ao entryId e deduplicada por (protocol, externalId).
Alternativas Consideradas e Rejeitadas
Proxy reverso unificador sobre instâncias monolíticas: rejeitado por exigir reescrita de assinaturas, traduyão biunívoca de URIs e agregação de paginação em tempo real entre nós que assumem autoridade exclusiva sobre seus próprios bancos.
Modelagem acoplada ao schema de um único protocolo: rejeitado porque limites rígidos (como tamanho de texto/facetas no Bluesky ou formato append-only no Twxtt) distorceriam o armazenamento base.
Consequências e Arvore de Decisã para a Natasha
Se um protocolo exigir transformação destrutiva ou limite de tamanho (ex.: resumo com link no Bluesky ou linha única no Twxtt): a adaptação ocorre no adapter de saída, preservando o UniversalEntry integral no banco local.
Se houver dúvida sobre onde uma reação foi originada: o campo protocol e o externalId mantêm a rastreabilidade de origem sem quebrar a visão unificada por post.
Dívida técnica controlada: coleta de reações em redes sem webhook ou push direto (como polling ou leitura seletiva de relays/repositórios) deve respeitar o orçamento de CPU e rede do ambiente local.
