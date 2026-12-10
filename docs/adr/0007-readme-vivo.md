# ADR 0007 – README vivo: diagrama animado e simulador gerados de um manifesto

- **Status:** aceito em 2026-12-10 (pedido do usuário)
- **Data:** 2026-12-10

## Contexto

O usuário quer um README dinâmico, atualizado a cada commit e push, que mostre onde cada tecnologia trabalha e como as peças se comunicam, com simulações parecidas com o whiteboard animado de referência. Esse whiteboard tem blocos clicáveis, mensagens animadas e botões para forçar gol, cartão e carga.

O README do GitHub não executa JavaScript. Mas ele mostra SVG animado (SMIL) quando a imagem está no próprio repositório.

## Decisão

1. **Uma única fonte da verdade:** `docs/architecture/system.yaml` descreve os componentes (tecnologia, papel, fase, pasta), as ligações (tópico ou protocolo, tipo de mensagem) e os cenários (sequências de mensagens, como "gol → suspensão → reprecificação").
2. **Números medidos, nunca inventados:** `docs/architecture/metrics.yaml` guarda só valores medidos, cada um com a data, o comando que o produziu e a fase. Um componente sem medição aparece como "a medir" ou "planejado". A partir da Fase 11, o `make report` passa a alimentar esse arquivo.
3. **`make docs` gera três saídas:**
   - `docs/architecture/flow.svg`: diagrama animado para o README, em que mensagens percorrem as ligações. O que já existe aparece sólido, a fase em andamento aparece destacada, e o que está planejado aparece tracejado e apagado.
   - **Seção do README entre marcadores:** estado de cada componente por fase, ligações com tópico e formato, cenários passo a passo e as métricas medidas com a origem de cada uma.
   - `docs/simulator/index.html`: simulador interativo no estilo do whiteboard. Tem blocos clicáveis, botões (iniciar, forçar gol, cartão vermelho, carga ×10) e um painel com as odds calculadas de verdade (Poisson com margem). Ele mostra, para cada bloco, se já existe, em que fase está e o que já foi medido.
4. **Sempre atualizado:** o `make docs-check` roda na CI e falha se o README, o SVG ou o simulador estiverem diferentes do que o manifesto gera. Ao fim de cada fase, eu atualizo o manifesto e as métricas no mesmo PR.
5. **Publicação:** o simulador vai como artefato privado no claude.ai, para o usuário compartilhar quando quiser. Na Fase 12 ele vai para o Netlify, junto com o console.

## Consequências

- Mudou a arquitetura? A mudança começa no manifesto, e o README acompanha sem edição à mão.
- As latências mostradas no simulador são as medidas. Enquanto um trecho não existe, ele mostra "planejado" no lugar de um número.
