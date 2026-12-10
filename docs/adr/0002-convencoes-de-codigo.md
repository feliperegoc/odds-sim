# ADR 0002 – Convenções de código, parâmetros e arquitetura

- **Status:** proposto (aguardando aprovação da Fase 0)
- **Data:** 2026-12-09

## Contexto

O usuário pediu que todo o código seja escrito 100% em inglês, com boas práticas, configuração parametrizada e uma arquitetura clara. Este ADR transforma esse pedido em regras que valem para todas as fases.

## Decisão

### Idioma

- **Inglês** em todo o código: identificadores, comentários, docstrings, mensagens de log e de erro, nomes de testes, nomes de tópicos e de tabelas, e mensagens de commit.
- **Português** só na documentação para pessoas: READMEs, ADRs, `docs/` e as mensagens ao usuário, como já define o `CLAUDE.md`.

### Parâmetros, sem números mágicos

- Toda regra numérica de negócio é um parâmetro com valor padrão documentado. Exemplos: margem de 6%, odd mínima de 1,01, probabilidade mínima de 0,4%, atraso ao vivo de 3 s, tolerância de odd e tetos de exposição.
- **Precedência:** valor padrão no código < arquivo de configuração (YAML/TOML) < variável de ambiente < flag da CLI.
- **Configuração tipada e validada na partida:**
  - Python: `pydantic-settings`;
  - Rust: `serde` + `figment` (ou `config`), com validação explícita;
  - TypeScript: `zod`.
- Configuração inválida derruba o serviço na partida, com uma mensagem clara. Nunca fica para falhar em tempo de execução.
- Segredos só por variável de ambiente (`.env`, que não vai para o repositório). O `.env.example` lista cada variável.

### Arquitetura de cada serviço (portas e adaptadores)

```
domain/     regras puras: preço, margem, estados, liquidação. Sem I/O, sem relógio, sem aleatoriedade global.
ports/      interfaces (traits no Rust, Protocols no Python) para o que o domínio precisa de fora.
adapters/   Kafka/Redpanda, Redis, Postgres, ClickHouse, HTTP/WebSocket. Implementam as portas.
app/        composição: lê a configuração, monta os adaptadores e liga tudo (main / entrypoint).
```

- O domínio recebe o tempo e a semente aleatória como parâmetros (um `Clock` injetável e um RNG com seed). Isso deixa os testes determinísticos e os testes estatísticos reproduzíveis.
- O domínio é testado sem infraestrutura (testes unitários e de propriedade). Os adaptadores são testados com `testcontainers`.
- O código compartilhado entre serviços da mesma linguagem vai para bibliotecas do workspace: crates no `Cargo.toml` e pacotes no `uv`. Não se copia código.
- Os serviços só se comunicam por mensagens Protobuf (`proto/`) ou pela API documentada (OpenAPI).

### Boas práticas verificadas automaticamente

| Linguagem  | Regras                                                                                                                           |
| ---------- | -------------------------------------------------------------------------------------------------------------------------------- |
| Python     | type hints em tudo; `ruff` (E, F, W, I, B, UP, SIM, RUF) e `black`; `mypy --strict` a partir da Fase 2                           |
| Rust       | `clippy -D warnings`; `rustfmt`; erros com `thiserror` nas bibliotecas e `anyhow` só nos binários; sem `unwrap()` fora de testes |
| TypeScript | `strict` + `noUncheckedIndexedAccess`; `prettier`; sem `any`                                                                     |
| Todas      | logs estruturados (JSON) com `trace_id`; uma métrica e um span por etapa do caminho crítico                                      |

## Consequências

- Há um pouco mais de código de estrutura no começo (portas, configuração tipada), em troca de testes rápidos e determinísticos e de poder trocar a infraestrutura (por exemplo, Flink por processamento dentro do motor) sem mexer no domínio.
- O `mypy --strict` entra na CI junto com o primeiro código de domínio Python (Fase 2).
