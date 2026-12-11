# CLAUDE.md – regras permanentes do projeto odds-sim

Simulador de uma plataforma B2B de odds esportivas, com dados falsos. O plano completo está em `HANDOFF.md`, que é a fonte da verdade sobre fases, arquitetura e regras de negócio.

## Retomada (nova sessão, outro agente ou trabalho manual)
- **Antes de qualquer código, leia `docs/ESTADO-ATUAL.md`**: o roteiro em vigor de todas as fases, o passo em que paramos, o que já foi verificado, o próximo passo exato e o registro de ocorrências que mudaram o plano.
- Toda ocorrência que mude o plano (bug que muda o desenho, ferramenta que sumiu, meta que não fecha, pedido novo) entra no registro de ocorrências e ajusta os passos de todas as fases afetadas, inclusive as futuras.
- Atualize `docs/ESTADO-ATUAL.md` ao concluir cada passo (no mesmo commit) e antes de encerrar a sessão ou perto do limite de uso, mesmo no meio de um passo.
- Nada fica só na cópia local: faça commit na branch da fase (`wip: ...` se os testes ainda não passam) e dê push.
- Não decida de novo o que já está decidido: consulte os ADRs em `docs/adr/` e a seção "Decisões tomadas nesta fase" do estado atual.

## Como trabalhar
- Trabalhe **uma fase por vez**. Ao terminar, envie o checkpoint no formato do `HANDOFF.md` e **pare até o usuário responder "aprovado"**.
- **Nada está pronto sem teste passando.** Mostre a saída real dos comandos. Nunca invente números de teste, cobertura ou latência.
- Antes de dizer que algo funciona, rode e confira. Se não deu para testar, diga isso claramente.
- Bug encontrado: primeiro escreva um teste que falha, depois corrija.
- Ao mudar algo, rode a suíte inteira da área afetada, não só o teste novo.
- Decisões relevantes e desvios do plano viram um ADR em `docs/adr/`.
- Ao fim de cada fase, atualize `docs/PROGRESSO.md`.

## Comandos
- `make doctor`: verifica as ferramentas
- `make up` / `make down`: sobe e derruba a infraestrutura local
- `make test`: testes rápidos (unitários e de propriedade)
- `make test-all`: tudo, incluindo integração, ponta a ponta e benchmarks
- `make e2e`: um jogo simulado completo, conferindo o resultado
- `make bench`: benchmarks (criterion e pytest-benchmark)
- `make load SCENARIO=<nome>`: testes de carga com k6
- `make report`: gera o relatório de desempenho e o `metrics.json`

## Convenções
- Código, nomes e commits em inglês. READMEs, ADRs e mensagens ao usuário em português.
- Python: 3.12, uv, ruff e black, type hints, pytest e hypothesis.
- Rust: stable, clippy sem warnings, rustfmt, proptest e criterion.
- TypeScript: strict, Vite, Vitest e Playwright.
- Mensagens entre serviços: só Protobuf definido em `proto/`. Rode `buf lint` e `buf breaking` a cada mudança.
- Toda imagem Docker precisa funcionar em amd64 e arm64.

## Nunca
- Commitar segredos. Use `.env`, que fica no `.gitignore`.
- Usar dados reais de apostadores, dinheiro real ou feeds licenciados.
- Medir a latência do caminho crítico com serviços em outro provedor.
- Deixar uma VM paga ligada depois do benchmark.
- Avançar de fase sem aprovação.
