ADR-005: Identidade Multi-Chave, Autenticação e Gestão de Segredos
Status: Aceito
Data: 2026-11-22
Contexto
Embora o Trama tenha sido desenhado para uma única operadora por instância (single-tenant por padrão), cada protocolo de borda exige seu próprio mecanismo criptográfico de identidade e assinatura:

ActivityPub: par de chaves assimétricas (RSA-2048 ou Ed25519) exposto no documento Person via publicKeyPem para validar HTTP Signatures no inbox e assinar envios no outbox.
Nostr: par de chaves na curva secp256k1 (npub / nsec ou hex) para assinar eventos com Schnorr e publicar em relays.
ATProto (Bluesky): identificador descentralizado (did:plc:... ou did:web:...) acompanhado de chave de assinatura de repositório ou App Password / sessão autenticada no PDS.
IndieWeb (IndieAuth / Micropub): verificação de identidade via domínio próprio (rel="me") e emissão de tokens Bearer de escopo restrito (create, update, delete, media) para clientes externos como Quill, Indigenous ou scripts CLI.
Painel Administrativo Web e API Local: autenticação humana simples, resistente a força bruta e sem dependência de provedores externos de login.

Além disso, o sistema precisa funcionar sem atrito tanto em VPS/servidor local quanto no deploy click-and-go da Cloudflare, onde segredos não ficam em arquivos soltos no disco.
Decisão
1. Modelo de Identidade Unificada (ActorIdentity)
O Trama mantém um registro único de identidade de perfil (actor_profile) que ancora o domínio canônico (https://lumen.pink) e vincula as identidades públicas de cada protocolo:

Domínio raiz e WebFinger: acct:lumen@lumen.pink resolvido dinamicamente via /.well-known/webfinger.
h-card canônico: renderizado na raiz do domínio (/), servindo simultaneamente como perfil humano e ponto de descoberta IndieAuth (authorization_endpoint, token_endpoint, micropub, webmention).
Mapeamento cruzado (Equivalence Links): o h-card raiz e o objeto Person do ActivityPub expõem alsoKnownAs / rel="me" apontando para o did:plc do Bluesky e o npub do Nostr, permitindo verificação cruzada transparente.
2. Autenticação Humana e de Clientes (Entrada)
Canal
Mecanismo Adotado
Escopo e Proteção
Painel Web (Admin)
Passkeys (WebAuthn) como padrão + senha forte com Argon2id como fallback
Sessão via cookie HttpOnly, Secure, SameSite=Lax assinado com HMAC-SHA256; rate-limit progressivo no login.
Clientes Micropub / CLI
Tokens Bearer opacos armazenados via hash SHA-256 no banco (api_tokens)
Escopos granulares (post:write, media:upload, reactions:read); revogáveis individualmente sem trocar a senha principal.
IndieAuth OAuth2 / PKCE
Endpoints integrados /auth e /token com desafio PKCE obrigatório (S256)
Permite conectar clientes IndieWeb móveis ou web usando apenas o domínio próprio.
3. Gestão de Segredos e Chaves Criptográficas (Saída)
Nenhuma chave privada (nsec, chave privada RSA/Ed25519 do ActivityPub, segredo HMAC de sessão ou token de PDS) pode ser gravada em texto claro dentro do banco SQLite/D1 comum (evitando vazamento caso um backup do banco seja exposto).

Injeção via Camada de Ambiente (SecretProvider):
Em VPS / Servidor Local: variáveis de ambiente (TRAMA_MASTER_KEY, TRAMA_AP_PRIVATE_KEY, TRAMA_NOSTR_NSEC, TRAMA_BSKY_APP_PASSWORD) carregadas via systemd EnvironmentFile (permissão 0600) ou arquivo .env fora do diretório público.
Na Cloudflare Workers: uso nativo de Workers Secrets (wrangler secret put ou provisionados automaticamente no setup click-and-go), mantidos criptografados fora do banco D1.
Envelopamento Opcional no Banco (Para Rotação via Painel):
Caso a operadora configure ou rotacione chaves de protocolos pela interface web, os segredos são criptografados antes de ir para a tabela encrypted_secrets usando XChaCha20-Poly1305 derivado de uma única TRAMA_MASTER_KEY de 32 bytes.
4. Bootstrap Zero-Friction (Primeiro Acesso)
Para facilitar a adoção por pessoas não técnicas no deploy click-and-go:

Na primeira inicialização (quando actor_profile está vazio), o Trama gera automaticamente o par de chaves ActivityPub e o par de chaves Nostr, exibe um assistente único de configuração inicial protegido por um token temporário de setup (setup_token válido por 15 minutos ou até a conclusão do wizard) e permite vincular opcionalmente uma conta Bluesky existente.
Alternativas Consideradas e Rejeitadas
Arquitetura multi-tenant (várias usuárias na mesma instância): rejeitada porque multiplica a complexidade de isolamento de dados, moderação, cotas de D1/R2 e rotas WebFinger/DID, contrariando o objetivo de uma ferramenta pessoal leve e soberana.
Armazenar chaves privadas em texto puro na tabela de configurações do SQLite: rejeitado porque facilita exfiltração total da identidade caso um snapshot do banco seja copiado ou sincronizado para backup.
Exigir provedor OAuth externo (Auth0, Clerk, etc.): rejeitado por criar dependência de terceiros e quebrar o funcionamento offline/self-hosted.
Consequências e Árvore de Decisão para a Natasha
A estrutura operacional abaixo define como agir em cada cenário prático de gestão de chaves e acessos:

Necessidade de Backup de Dados (trama.db ou export D1)
Ação: Executar o backup normalmente.
Garantia: O arquivo contém apenas postagens, reações e metadados públicos. As chaves privadas permanecem seguras nas variáveis de ambiente, Secrets ou cifradas via TRAMA_MASTER_KEY.
Conexão de Aplicação Externa (App Mobile, Script CLI ou Cliente Micropub)
Ação: Gerar um token Bearer dedicado com escopo restrito (ex.: post:write) na tabela api_tokens.
Restrição: Nunca compartilhar a senha principal ou Passkey da conta. Revogar o token individualmente caso o dispositivo seja perdido.
Suspeita de Comprometimento de Chave de Protocolo
Se for chave do Bluesky (ATProto): Revogar a App Password no painel do Bluesky e atualizar o valor no Trama.
Se for chave do ActivityPub / Nostr: Gerar um novo par de chaves pelo painel e emitir o aviso automático de rotação para a rede.
Garantia: O domínio canônico e o histórico de postagens locais (entries) permanecem intactos e preservados.
