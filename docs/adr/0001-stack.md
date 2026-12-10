# ADR 0001 – Stack e ajustes para a máquina local

- **Status:** proposto (aguardando aprovação da Fase 0)
- **Data:** 2026-12-09

## Contexto

O `HANDOFF.md` define a stack (seção 2) e um orçamento de memória para uma máquina de 16 GB (seção 7). Este ADR confirma a stack para a máquina de desenvolvimento e registra os ajustes necessários.

Máquina local (saída do `make doctor`):

| Item        | Valor                                                     |
| ----------- | --------------------------------------------------------- |
| CPU         | Apple M5, 10 núcleos (4 de desempenho + 6 de eficiência)  |
| RAM         | 16 GB                                                     |
| Arquitetura | arm64                                                     |
| Sistema     | macOS 27.0.1                                              |
| Docker      | 29.7.2 (Docker Desktop, VM Linux aarch64), Compose v5.4.0 |

## Decisão

### 1. Stack confirmada, sem trocas de tecnologia

| Linguagem / ferramenta         | Versão usada                | Como é gerenciada                                                       |
| ------------------------------ | --------------------------- | ----------------------------------------------------------------------- |
| Python                         | 3.12.16                     | `uv` (workspace na raiz; o `python3` do sistema é o 3.14 e não é usado) |
| Rust                           | stable 1.100.1, edição 2024 | `rustup` (Homebrew, keg-only) + `rust-toolchain.toml`                   |
| Node / pnpm                    | 24.16 / 12.28               | workspace pnpm na raiz (`web/*`)                                        |
| k6, buf, Terraform, pre-commit | 2.4 / 1.76 / 1.17 / 4.7     | Homebrew                                                                |

Monorepo com três workspaces na raiz: `pyproject.toml` (uv), `Cargo.toml` (cargo) e `pnpm-workspace.yaml` (pnpm). Cada serviço novo entra como membro do workspace da sua linguagem.

### 2. Ajustes para o macOS

- **GNU Make 3.81.** É a versão que vem no macOS. Ela ignora `.SHELLFLAGS` e procura os comandos com o PATH original, então o `Makefile` resolve o `cargo` por caminho absoluto. Não exigimos o `gmake`, para manter `make` como comando único.
- **rustup keg-only.** O Homebrew não coloca o rustup no PATH. O `Makefile` e o `scripts/doctor.sh` adicionam o caminho. No terminal do usuário, falta adicionar ao `~/.zshrc`:
  `export PATH="/opt/homebrew/opt/rustup/bin:$HOME/.cargo/bin:$PATH"`.
- **pnpm 12** bloqueia scripts de instalação por padrão. Liberamos só o `esbuild` (usado pelo Vitest/Vite) em `allowBuilds`, no `pnpm-workspace.yaml`.

### 3. Memória: Docker Desktop com 8 GB e perfis do Compose

No macOS, todos os contêineres rodam dentro de uma VM Linux. A proposta inicial era dar 10 GB a essa VM. Medimos o uso real em 2026-12-09, sem nenhum contêiner rodando:

| Item                                              | Uso            |
| ------------------------------------------------- | -------------- |
| Kernel (wired)                                    | 2,8 GB         |
| Google Chrome                                     | 4,9 GB         |
| Sessões do Claude (CLI + app)                     | 1,8 GB         |
| VS Code, Mattermost, Spotify, Docker.app e outros | ≈ 2,5 GB       |
| Swap já em uso                                    | 5,5 GB de 7 GB |

Com 10 GB para o Docker, o total passaria de 16 GB, e a troca de memória com o disco distorceria as medições de latência. **Decisão: 8 GB, 8 CPUs e 2 GB de swap** para o Docker. A VM reporta 7,75 GB utilizáveis. O `make doctor` avisa abaixo de `DOCKER_MIN_MEM_GB` (padrão 7).

A stack se divide em perfis do Compose. Os perfis pesados não sobem todos ao mesmo tempo:

A stack se divide em perfis do Compose, para não ligar tudo sem necessidade:

| Perfil    | Serviço                                          | Limite              | Observação                                  |
| --------- | ------------------------------------------------ | ------------------- | ------------------------------------------- |
| núcleo    | Redpanda                                         | 1,5 GB              | `--memory 1G --reserve-memory 0`, `--smp 2` |
| núcleo    | Redpanda Console                                 | 256 MB              |                                             |
| núcleo    | PostgreSQL 16                                    | 512 MB              |                                             |
| núcleo    | Redis (ou Valkey)                                | 256 MB              | `maxmemory 192mb`                           |
| núcleo    | ClickHouse                                       | 1,5 GB              | `max_server_memory_usage` ajustado          |
| núcleo    | MinIO                                            | 256 MB              |                                             |
| `obs`     | grafana/otel-lgtm                                | 1 GB                | ligado nos benchmarks e no checkpoint       |
| núcleo    | Serviços em Rust (motor, API, BetBuilder, risco) | 4 × 192 MB ≈ 768 MB |                                             |
| núcleo    | Gerador (Python)                                 | 256 MB              |                                             |
| núcleo    | Envoy                                            | 128 MB              | a partir da Fase 6                          |
| `stream`  | Flink (JobManager + TaskManager)                 | 2 GB                | depende do ADR da Fase 5                    |
| `quant`   | MLflow + Dagster                                 | 1 GB                | só sob demanda (`make train`)               |
| **Total** | **núcleo + obs**                                 | **≈ 6,4 GB**        | uso normal; cabe em 7,75 GB                 |
| **Total** | **núcleo + obs + quant**                         | **≈ 7,4 GB**        | só durante `make train`                     |
| **Total** | **tudo ligado**                                  | **≈ 9,4 GB**        | **não cabe**: `stream` e `quant` se excluem |

Os limites da tabela são tetos. O uso real em repouso costuma ficar bem abaixo deles e é medido no checkpoint da Fase 1 (`docker stats`).

**Regra para benchmarks:** feche o Chrome e outros aplicativos pesados, e confira se o swap não está crescendo (`sysctl vm.swapusage`) antes e depois. O relatório registra a pressão de memória da máquina.

### 4. Medição de latência

No Mac, o tráfego entre o host e a VM do Docker passa por uma camada de virtualização de rede. Para a meta de p99 < 2 ms no caminho crítico (gerador → Redpanda → motor → API), **os quatro componentes rodam dentro da mesma rede do Compose** nos benchmarks, e a latência é medida pelo OpenTelemetry dentro dos serviços. Números medidos a partir do host do macOS são registrados à parte e não contam para a meta.

## Consequências

- O Docker Desktop foi ajustado para 8 GB, 8 CPUs e 2 GB de swap (`settings-store.json`), e o Docker foi reiniciado.
- A Fase 5 deve dar peso extra à opção sem Flink (processamento dentro do motor ou Kafka Streams), já que o Flink (2 GB) só cabe com o perfil `quant` desligado.
- O ARM64 é a arquitetura nativa aqui. O amd64 é validado na CI (runners `ubuntu-latest`) e com `docker buildx` a partir da Fase 1.
- Se a Fase 5 escolher processar a suspensão dentro do próprio motor em vez do Flink, o perfil `stream` deixa de existir e sobram cerca de 2 GB.
