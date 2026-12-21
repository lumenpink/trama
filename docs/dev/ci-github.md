# CI no GitHub — contrato

Desde o #81 (decisão da Lumen de 2026-12-21, molde do mocambo#99), a
única esteira deste repo é `.github/workflows/ci.yml`, no GitHub
Actions. A Gambi não roda workflow do Trama (Actions desligado pela
estancada do tulipa-infra#220) e `.forgejo/workflows/` foi removido.

## Jobs

- **checks** — o portão de merge. Roda na imagem hermética
  `ghcr.io/lumenpink/gost-ci-rust`: `cccp hook --install`,
  `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
  `cargo test --workspace` e, em **modo relatório** (não bloqueia),
  `cccp check --strict`. Merge só com fmt/clippy/testes verdes lidos
  no head exato da branch. A auditoria é relatório no molde do
  Mocambo enquanto a norma não conhece a rota do GitHub (GOSPLAN-009
  ainda exige `.forgejo/workflows`; cláusula em redação no
  gosplan#32) e o repo carrega não conformidades anteriores à
  migração, registradas no #81 (GOSPLAN-007 `site/`, GOSPLAN-008
  banner, KOLLONTAI-011 termo proibido em documento histórico de
  decisões). Sanadas elas e publicada a cláusula, a auditoria volta
  a bloquear.
- **image** — build do `Dockerfile` e push pro GHCR,
  `ghcr.io/<owner>/<repo>` derivado de `github.repository`, com as
  tags da VERSION canônica do commit e `sha-<SHA exato>`. Só em push
  na `main` ou tag `v*`, depois dos checks. A VERSION pode conter `+`
  (metadado de build do SemVer), inválido em tag Docker/OCI: a tag de
  versão usa a forma sanitizada (`+` por `-`), sem tocar na VERSION.

## Desacoplamento

Nenhum endereço da fábrica hardcoded no workflow. O job `image` só
roda com a variável de repo `IMAGE_PUBLISH=true`; sem a variável ele é
pulado como verde — um clone fora da fábrica roda a esteira inteira
verde. A ativação do publish acompanha a fiação da entrega no
Kombinat: casa só entrega, puxando a imagem do GHCR pelo SHA exato
após o verde. O deploy em si é ato separado via tulipa-infra.

## Armadilhas conhecidas

- Job em contêiner: registrar `safe.directory` pro `$GITHUB_WORKSPACE`
  logo após o checkout, senão o git recusa por *dubious ownership*.
- Nada de mapa `env` com `no_proxy` e `NO_PROXY` juntos (o compilador
  de workflows do GitHub rejeita o arquivo inteiro).
- O registro de crates da Gambi vai versionado no repo
  (`.cargo/config.toml`); as dependências internas são públicas e
  resolvem por leitura anônima, sem segredo neste workflow.
