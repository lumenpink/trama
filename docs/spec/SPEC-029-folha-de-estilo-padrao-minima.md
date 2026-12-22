# SPEC-029: Folha de estilo padrão mínima nas páginas IndieWeb

Ticket #86, pedido da Lumen em 2026-12-21: "um csszinho simples
pra página inicial ficar melhorzinha". Conferido no código: não
é configuração que falte — não existe CSS nenhum.

## Causa

- `page_shell` (`crates/trama-adapter-indieweb/src/render.rs`)
  monta o `<head>` de toda página do tenant (home e página de
  entrada) sem nenhuma folha de estilo: nem `<style>`, nem
  `<link rel="stylesheet">`. As páginas saem com as classes
  (`h-card`, `h-entry`, `syndication`…) marcadas e renderizam
  no padrão cru do navegador, em todos os tenants do
  condomínio.

## Contrato

- Toda página emitida pelo `page_shell` carrega a folha padrão:
  um bloco `<style>` no `<head>`, a partir de uma constante no
  adapter (`DEFAULT_CSS`). Home e página de entrada, sem
  exceção.
- A folha é mínima e fechada:
  - fonte do sistema (`font-family` de pilha do sistema, sem
    fonte externa);
  - largura máxima de leitura de ~42rem, centrada, com
    `line-height` confortável;
  - `img { max-width: 100%; height: auto; }`;
  - espaçamento vertical entre blocos;
  - rodapé de sindicação (`.syndication`) discreto;
  - `@media (prefers-color-scheme: dark)` com fundo e texto
    escuros.
- Nenhum recurso externo: sem `<link rel="stylesheet">`, sem
  `@import`, sem URL de fonte ou de imagem na folha, sem JS.
  A folha muda com o binário e vale igualmente pra todos os
  tenants.

## Decisões recusadas

- **Rota `/style.css` nova servida pelo tenant** — recusada:
  mais uma superfície por tenant pra manter (cache,
  content-type, 404), pra uma folha pequena que muda junto
  com o binário. O bloco embutido não pede endpoint nenhum.
- **Personalização por tenant** (CSS próprio por operadora) —
  recusada nesta fatia: o defeito é a ausência total de
  estilo, não a falta de temas. Tema por tenant é fatia
  própria, se um dia fizer falta.

## Aceite

- Teste de renderização: a home e a página de entrada contêm
  o bloco `<style>` com as regras-chave (largura máxima,
  `prefers-color-scheme`, `img` responsiva) e nenhum
  `<link rel="stylesheet">` nem `@import`.
- Suíte de renderização existente verde; inspeção visual da
  home servida fica pro aceite pós-deploy (este ticket não
  deploya).
