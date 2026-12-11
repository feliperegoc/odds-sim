# Roteiro e estado atual

> **Leia isto antes de mexer em qualquer código.** Este é o ponto de retomada para uma nova
> sessão, outro agente de IA ou alguém codando à mão. Traz os passos de **todas as fases**, o
> que já foi feito e verificado, o próximo passo exato e o **registro de ocorrências** que
> mudaram o plano. O `HANDOFF.md` é o plano original; este arquivo é o plano **em vigor**, com
> todas as mudanças aprovadas ou descobertas no caminho. As regras de manutenção estão no fim.

## Onde estamos

|                         |                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                     |
| ----------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Atualizado em**       | 2026-12-11                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                          |
| **Fase atual**          | 6 – API de distribuição (começando)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                 |
| **Branch**              | `fase-06-api` (base `main` em `882f989`, merge do PR #6)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                            |
| **Última aprovação**    | Fase 5, com desvio (p99 < 5 ms do gol à suspensão sob carga a comprovar na Fase 12)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                 |
| **Próximo passo exato** | Feito: ADR 0011 (proposto), contrato `distribution.proto` com JSON canônico, livro do motor no Valkey (`odds:book:`) e restauração de checkpoint independente da ordem (ocorrências 22 e 23). Próximo: esqueleto de `services/distribution-api` com o livro em memória e a partida a partir do Valkey (teste antes). **Antes do checkpoint da Fase 6:** A/B de `make bench-latency` contra o motor do `main` para confirmar que o livro no Valkey não pesa no caminho crítico (no `make e2e`, motor p50 0,14 ms, p99 1,48 ms, com 8,5 GB de swap). Republicação do simulador **não** é desta sessão |

## Ordem de leitura para quem chega agora

1. `CLAUDE.md` (ou `AGENTS.md`, para agentes que não são o Claude): regras permanentes.
2. Este arquivo: o roteiro em vigor e onde paramos.
3. `HANDOFF.md` § 0 (como trabalhar), § 4 (regras de negócio) e a seção da fase atual.
4. Os ADRs citados na fase atual (`docs/adr/`). Não reabra uma decisão registrada sem perguntar ao usuário.

Legenda: ✅ feito e verificado · 🔄 em andamento · ⬜ não começou · ⚠️ feito com desvio · ➕ passo acrescentado ao plano original (a origem está no registro de ocorrências)

## Roteiro de todas as fases

### Fase 0 – Ambiente e esqueleto ✅ (aprovada em 2026-12-09, PR #1)

| #   | Passo                                                                                                | Situação |
| --- | ---------------------------------------------------------------------------------------------------- | -------- |
| 0.1 | Verificar as ferramentas (`make doctor`) e a máquina (CPU, RAM, arquitetura)                         | ✅       |
| 0.2 | Estrutura de pastas, `Makefile`, `.gitignore`, `.env.example`, `CLAUDE.md`, `PROGRESSO.md`, ADR 0001 | ✅       |
| 0.3 | pre-commit (ruff, black, clippy, rustfmt, prettier) e CI no GitHub Actions                           | ✅       |
| 0.4 | ➕ Convenções: código em inglês, configuração por parâmetros, arquitetura limpa (ADR 0002)           | ✅       |

### Fase 1 – Contratos e infraestrutura local ✅ (aprovada em 2026-12-10, PR #2)

| #   | Passo                                                                                                        | Situação                    |
| --- | ------------------------------------------------------------------------------------------------------------ | --------------------------- |
| 1.1 | Compose com Redpanda + Console, Postgres, Valkey, ClickHouse, armazenamento S3 e otel-lgtm, com healthchecks | ⚠️ RustFS no lugar do MinIO |
| 1.2 | Contratos Protobuf em `proto/` (`buf lint` e `buf breaking` na CI)                                           | ✅                          |
| 1.3 | Tópicos particionados por `match_id` (`scripts/create-topics.sh`)                                            | ✅                          |
| 1.4 | Migrações do Postgres (golang-migrate) e tabelas do ClickHouse                                               | ✅                          |

### Fase 2 – Gerador de partidas falsas ✅ (aprovada em 2026-12-10, PR #3)

| #   | Passo                                                                                     | Situação |
| --- | ----------------------------------------------------------------------------------------- | -------- |
| 2.1 | Simulação minuto a minuto (gols, cartões, pênaltis, VAR, pressão, substituições)          | ✅       |
| 2.2 | CLI (partidas, velocidade, seed, duração) e publicação com o horário de criação no header | ✅       |
| 2.3 | ➕ Aquecimento do produtor idempotente (tópico `simulator.heartbeat`) e Nagle desativado  | ✅       |

### Fase 3 – Modelos quantitativos ✅ (aprovada em 2026-12-10, PR #4)

| #   | Passo                                                                                  | Situação |
| --- | -------------------------------------------------------------------------------------- | -------- |
| 3.1 | Dixon-Coles em Python e precificação de referência de todos os mercados                | ✅       |
| 3.2 | Pipeline Dagster → MLflow → parâmetros em Protobuf no Kafka e JSON no Valkey           | ✅       |
| 3.3 | ➕ Desafiante de ML (LightGBM) comparado ao Dixon-Coles; o vencedor publica (ADR 0006) | ✅       |

### Fase 4 – Motor de preço em Rust ⚠️ (aprovada com desvio em 2026-12-11, PR #5)

| #   | Passo                                                                                         | Situação                                      |
| --- | --------------------------------------------------------------------------------------------- | --------------------------------------------- |
| 4.1 | Núcleo de preço em Rust com paridade contra o Python (10.000 estados, pior diferença 7,6e-11) | ✅                                            |
| 4.2 | Motor: deltas numerados, snapshots, sinks em Valkey e ClickHouse fora do caminho crítico      | ✅                                            |
| 4.3 | OpenTelemetry: histogramas por etapa e traces                                                 | ✅                                            |
| 4.4 | p99 do evento à publicação < 2 ms                                                             | ⚠️ 5,82 ms local; comprovar na Fase 12 (12.5) |

### Fase 5 – Ao vivo e suspensão ⚠️ (aprovada com desvio em 2026-12-11, PR #6)

| #    | Passo                                                                                                                            | Situação | Onde                                                      | Como foi verificado                                                                                                                                                                                                                                                                                                                                                                                                                                                     |
| ---- | -------------------------------------------------------------------------------------------------------------------------------- | -------- | --------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 5.1  | ADR comparando Flink, Kafka Streams e processamento no motor                                                                     | ✅       | `docs/adr/0010-ao-vivo-e-suspensao.md` (aceito)           | aprovação no checkpoint                                                                                                                                                                                                                                                                                                                                                                                                                                                 |
| 5.2  | Máquina de estados pura (regras 5 e 6; travas de pênalti, VAR e trader)                                                          | ✅       | `crates/live-control/`                                    | `cargo test -p live-control`: 7 passed (proptest 2.000 casos)                                                                                                                                                                                                                                                                                                                                                                                                           |
| 5.3  | Contratos: `MarketStatus.origin`, `engine_checkpoint.proto`, tópico `engine.checkpoints`                                         | ✅       | `proto/oddsim/v1/`, `scripts/create-topics.sh`            | `buf lint`, `buf breaking`, `test_kafka.py`: 11 passed                                                                                                                                                                                                                                                                                                                                                                                                                  |
| 5.4  | Motor suspende **antes** de precificar, publica em `markets.control`, ignora os próprios comandos e reabre com snapshot          | ✅       | `services/pricing-engine/src/{engine,book,kafka}.rs`      | `cargo test -p pricing-engine`: 14 passed                                                                                                                                                                                                                                                                                                                                                                                                                               |
| 5.5  | Checkpoints por partição, em rodízio e só das que mudaram; restauração ao iniciar; ➕ partidas sem evento há 3 h saem da memória | ✅       | `engine.rs`, `kafka.rs`                                   | testes `only_partitions_that_changed_need_a_checkpoint`, `idle_matches_are_evicted_and_leave_the_checkpoint`; caos: 4 passed                                                                                                                                                                                                                                                                                                                                            |
| 5.6  | Latência gol → SUSPENSO: histograma, span `suspend`, span `market.suspended` e painel no Grafana                                 | ⚠️       | `telemetry.rs`, `infra/otel/dashboards/`                  | `make e2e`: 1,41 ms (p99 2,17 ms, n=5); `make bench-latency` com 100 partidas: p99 5,42 ms (meta 5), cauda causada pelo broker com o Mac em swap; desvio proposto no ADR 0010                                                                                                                                                                                                                                                                                           |
| 5.7  | Integração: gol → suspende → repreça → reabre; caos (SIGKILL no motor no meio da partida)                                        | ✅       | `tests/infra/test_live_control.py`                        | 4 passed (junto com `test_pricing_engine.py`)                                                                                                                                                                                                                                                                                                                                                                                                                           |
| 5.8  | `make e2e`: partida completa com gol forçado, linha do tempo e conferência do resultado                                          | ✅       | `scripts/e2e/match.py` (roda na imagem do feed-simulator) | `make e2e`: "e2e ok", 5 gols → 5 SUSPENSO/ABERTO, fim FECHADO; gol forçado SUSPENSO em 1,413 ms; nova rodada no checkpoint: SUSPENSO 3,188 ms, ABERTO 4,190 ms, trace `e40d0a22…` (trânsito no broker 3,07 ms; `suspend` 0,17 ms)                                                                                                                                                                                                                                       |
| 5.9  | Documentação viva (`system.yaml`: live-control), READMEs da crate e do motor, métricas                                           | ✅       | `docs/architecture/`, `crates/live-control/README.md`     | `make docs-check`; living-docs: 23 passed                                                                                                                                                                                                                                                                                                                                                                                                                               |
| 5.10 | `make lint`, `make test`, `make test-infra`, PR, CI verde, `PROGRESSO.md`, republicar o artefato do simulador                    | ✅       | PR #6 (`fase-05-ao-vivo` → `main`)                        | lint ok; `make test`: Python 106, Rust 37, TS 2; paridade ok; `make test-slow`: 14; `make test-infra`: 41 passed; artefato republicado (versão `1796999357-81a2`). CI: execução de `1c1bd7a` com integração verde (imagens canceladas pelo push seguinte); execução de `f1240f5` com 5 de 6 verdes, imagens amd64/arm64 incluídas, e a integração vermelha só no atraso do gerador (ocorrência 19); execução de `8c062f6`: 6 de 6 verdes; CI final verde antes do merge |
| 5.11 | Checkpoint com a linha do tempo de um gol (trace) e o ADR                                                                        | ✅       | mensagem de checkpoint (2026-12-11)                       | aprovado pelo usuário em 2026-12-11, com o desvio do ADR 0010                                                                                                                                                                                                                                                                                                                                                                                                           |

### Fase 6 – API de distribuição 🔄

| #   | Passo                                                                                                                                  | Situação |
| --- | -------------------------------------------------------------------------------------------------------------------------------------- | -------- |
| 6.1 | API em axum: REST (`/fixtures`, `/markets`, `/clients/{id}/config`) com OpenAPI gerada; ADR 0011 (proposto)                            | 🔄       |
| 6.2 | WebSocket: autenticação, snapshot inicial, deltas numerados, pedido de snapshot ao detectar buraco, heartbeat                          | ⬜       |
| 6.3 | ➕ Repassar também o estado do mercado (`markets.control`) aos clientes; o snapshot inicial inclui o estado (SUSPENSO, FECHADO…)       | ⬜       |
| 6.4 | OAuth2 client credentials (JWT local); margem e limites por cliente aplicados na saída                                                 | ⬜       |
| 6.5 | Envoy na frente, com rate limit por cliente                                                                                            | ⬜       |
| 6.6 | k6 `ws-1000` (zero erros, p99 evento → cliente < 10 ms)                                                                                | ⬜       |
| 6.7 | ➕ Métrica por conexão no k6 e cenário `ws-ramp` local, para tendência (ADR 0005)                                                      | ⬜       |
| 6.8 | ➕ Medir a latência de dentro da rede do compose ou com correção de relógio, nunca comparando o relógio do macOS com o da VM do Docker | ⬜       |

### Fase 7 – Apostas, risco e liquidação ⬜

| #   | Passo                                                                                                                        | Situação |
| --- | ---------------------------------------------------------------------------------------------------------------------------- | -------- |
| 7.1 | Endpoint de aposta (validação de odd, atraso ao vivo, recusa se suspenso), lendo o estado de `markets.control`               | ⬜       |
| 7.2 | Exposição em tempo real, limites dinâmicos e fator de stake por CLV                                                          | ⬜       |
| 7.3 | ➕ Classificação de apostadores profissionais por CLV com ML (ADR 0006)                                                      | ⬜       |
| 7.4 | Ledger imutável no Postgres; liquidação ao fim do jogo com as regras de anulação; a liquidação publica `SETTLED` ou `VOIDED` | ⬜       |
| 7.5 | ➕ Decidir com o usuário: partida descartada por inatividade no motor (feed morreu) é anulada como abandono? (ocorrência 18) | ⬜       |
| 7.6 | k6 com 500 apostas/s sem erros                                                                                               | ⬜       |

### Fase 8 – BetBuilder ⬜

| #   | Passo                                                                                                             | Situação |
| --- | ----------------------------------------------------------------------------------------------------------------- | -------- |
| 8.1 | Monte Carlo em Rust (rayon) a partir do estado atual da partida (reaproveitar o `MatchBook` do motor)             | ⬜       |
| 8.2 | Validação de combinações contraditórias; cache no Valkey pelo hash da combinação e do estado; combinações prontas | ⬜       |
| 8.3 | Endpoint na API; p99 < 20 ms sem cache e < 2 ms com cache                                                         | ⬜       |

### Fase 9 – Console de trading e widget ⬜

| #   | Passo                                                                                                                                      | Situação |
| --- | ------------------------------------------------------------------------------------------------------------------------------------------ | -------- |
| 9.1 | Console React + AG Grid por WebSocket: estado do mercado, ajuste manual, exposição, log de auditoria                                       | ⬜       |
| 9.2 | ➕ Suspensão manual pelo console publica `MarketStatus` com `origin = "trading-console"`; o motor já trata como trava do trader (ADR 0010) | ⬜       |
| 9.3 | Widget em Lit (Web Component) com tema configurável                                                                                        | ⬜       |
| 9.4 | Playwright: gol forçado (reaproveitar `scripts/e2e/match.py`) → células suspensas → atualizadas; axe; 100 partidas sem travar              | ⬜       |

### Fase 10 – CoPilot de IA ⬜

| #    | Passo                                                                              | Situação |
| ---- | ---------------------------------------------------------------------------------- | -------- |
| 10.1 | Serviço de texto → combinação via API do Claude com tool calling para o BetBuilder | ⬜       |
| 10.2 | Chave só no `.env`; limite de custo diário; avaliação com 30 frases (acerto ≥ 90%) | ⬜       |

### Fase 11 – Observabilidade e testes de carga completos ⬜

| #    | Passo                                                                                            | Situação |
| ---- | ------------------------------------------------------------------------------------------------ | -------- |
| 11.1 | Dashboards versionados: latência por etapa, throughput, lag, CPU, memória, erros                 | ⬜       |
| 11.2 | k6: normal, pico (10× apostas) e resistência (1 h)                                               | ⬜       |
| 11.3 | `make report` → `docs/relatorio-desempenho.md` e `metrics.json`, alimentando a documentação viva | ⬜       |
| 11.4 | ➕ SLOs, curva de capacidade e distribuição da latência por usuário (ADR 0005)                   | ⬜       |

### Fase 12 – Deploy na nuvem ⬜

| #    | Passo                                                                                                                                                                                         | Situação |
| ---- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------- |
| 12.1 | Demonstração 24/7 na Oracle Always Free (ARM, no máximo 2 OCPUs e 12 GB), k3s, stack reduzida, Grafana Cloud Free                                                                             | ⬜       |
| 12.2 | Terraform de VM de benchmark por hora (provedor escolhido em ADR), roda carga e relatório e **destrói a VM**                                                                                  | ⬜       |
| 12.3 | Console e site no Netlify; secrets só no GitHub Actions                                                                                                                                       | ⬜       |
| 12.4 | ➕ Capacidade real e teste de 3 regiões (ADR 0005), **com custo aprovado antes**                                                                                                              | ⬜       |
| 12.5 | ➕ Comprovar na VM Linux o p99 < 2 ms do evento à publicação (desvio da Fase 4) e o p99 < 5 ms do gol à suspensão; e o atraso do gerador com p99 < 50 ms a 500 partidas a 50× (ocorrência 19) | ⬜       |

### Fase 13 – Gateways de borda por região ⬜ (condicional)

| #    | Passo                                                                                                     | Situação |
| ---- | --------------------------------------------------------------------------------------------------------- | -------- |
| 13.1 | Só se o teste multirregião (12.4) mostrar necessidade: gateways WebSocket regionais sem estado de negócio | ⬜       |

### Em todas as fases

- ➕ Atualizar a documentação viva (`docs/architecture/*.yaml` → `make docs`) e republicar o artefato do simulador (ADR 0007).
- Atualizar `docs/PROGRESSO.md` ao aprovar a fase e este arquivo a cada passo.
- ➕ Marcar a aprovação em `system.yaml` e rodar `make docs` na branch da fase, **antes do merge** (regra 5).

## Registro de ocorrências que mudaram o plano

Cada linha é um problema ou pedido que alterou passos. A coluna "Mudança" diz o que passou a valer, e "Fases" diz onde o roteiro acima foi ajustado.

| #   | Data       | Fase | Ocorrência                                                                                                                                                                                                                                                                                                                                                                                              | Mudança                                                                                                                                                                                                          | Fases         | Referência                  |
| --- | ---------- | ---- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------- | --------------------------- |
| 1   | 2026-12-09 | 0    | O Make do macOS (3.81) não acha o `cargo` do rustup                                                                                                                                                                                                                                                                                                                                                     | O `cargo` é chamado pelo caminho do rustup; fora do Make, use `./scripts/cargo.sh`                                                                                                                               | todas         | `Makefile`                  |
| 2   | 2026-12-10 | 0    | Pedido do usuário: código 100% em inglês, boas práticas, parâmetros e arquitetura                                                                                                                                                                                                                                                                                                                       | Convenções obrigatórias                                                                                                                                                                                          | todas         | ADR 0002                    |
| 3   | 2026-12-10 | 1    | O MinIO parou de publicar imagens da edição comunitária                                                                                                                                                                                                                                                                                                                                                 | RustFS (API S3) no lugar do MinIO; serviço `object-storage`                                                                                                                                                      | 1, 3, 12      | ADR 0003                    |
| 4   | 2026-12-10 | 1    | O MLflow estourava a memória                                                                                                                                                                                                                                                                                                                                                                            | Imagem própria com execução de jobs desligada e limite de 512 MB                                                                                                                                                 | 3             | ADR 0003                    |
| 5   | 2026-12-10 | 1    | `make up` falhava na CI por ordem de subida                                                                                                                                                                                                                                                                                                                                                             | Núcleo primeiro, depois tópicos, bancos, buckets e migrações; perfis opcionais por último                                                                                                                        | todas         | `Makefile`                  |
| 6   | 2026-12-10 | 2    | O produtor idempotente levava ~500 ms para o primeiro envio, e o Nagle causava picos                                                                                                                                                                                                                                                                                                                    | Aquecimento com o tópico `simulator.heartbeat`; Nagle desativado em todo produtor do caminho crítico                                                                                                             | 2, 4, 5, 6    | ADR 0004                    |
| 7   | 2026-12-10 | 3    | Pedido do usuário: machine learning                                                                                                                                                                                                                                                                                                                                                                     | Desafiante LightGBM na Fase 3; ML no risco da Fase 7                                                                                                                                                             | 3, 7          | ADR 0006                    |
| 8   | 2026-12-10 | 3    | Pedido do usuário: README vivo com simulações                                                                                                                                                                                                                                                                                                                                                           | Manifesto da arquitetura, SVG animado e simulador interativo, atualizados a cada fase                                                                                                                            | todas         | ADR 0007                    |
| 9   | 2026-12-10 | 3    | Pedido do usuário: aguentar milhares de acessos de várias regiões                                                                                                                                                                                                                                                                                                                                       | SLOs, latência por usuário, `ws-ramp`, teste de 3 regiões e Fase 13 condicional                                                                                                                                  | 6, 11, 12, 13 | ADR 0005                    |
| 10  | 2026-12-11 | 4    | A paridade achou a correção de placar baixo (rho) aplicada fora do pré-jogo                                                                                                                                                                                                                                                                                                                             | Correção no Python e no Rust; a paridade roda na CI                                                                                                                                                              | 3, 4          | commit `ea2d3b2`            |
| 11  | 2026-12-11 | 4    | p99 local de 5,82 ms contra a meta de 2 ms (dois saltos pelo broker na VM do Docker)                                                                                                                                                                                                                                                                                                                    | Fase 4 aceita com desvio; a prova vai para a VM Linux (12.5); desempenho em primeiro lugar                                                                                                                       | 4, 12         | ADR 0009                    |
| 12  | 2026-12-11 | 4    | A CI estourava o tempo construindo a imagem do motor dentro do teste                                                                                                                                                                                                                                                                                                                                    | A CI constrói antes (`make engine-up`); o fixture tem tempo maior                                                                                                                                                | todas         | commit `d89a741`            |
| 13  | 2026-12-11 | 4    | O repositório ficou público, e havia um e-mail de outra conta nos commits                                                                                                                                                                                                                                                                                                                               | Histórico reescrito com o e-mail noreply do GitHub; todo commit usa o noreply                                                                                                                                    | todas         | git config local            |
| 14  | 2026-12-11 | 5    | O comando ABERTO era carimbado antes do snapshot repreçado                                                                                                                                                                                                                                                                                                                                              | Reabertura carimbada depois do snapshot; teste `the_reopening_is_stamped_after_the_repriced_snapshot`                                                                                                            | 5             | `engine.rs`                 |
| 15  | 2026-12-11 | 5    | O e2e publicado do macOS deu spans negativos no trace: o relógio do macOS difere do da VM do Docker                                                                                                                                                                                                                                                                                                     | Medições de latência rodam dentro da rede do compose (ou com correção de relógio)                                                                                                                                | 5, 6, 9, 11   | `Makefile` (`e2e`)          |
| 16  | 2026-12-11 | 5    | Pedido do usuário: documento de retomada para outras sessões, agentes ou trabalho manual                                                                                                                                                                                                                                                                                                                | Este roteiro, o `AGENTS.md` e a seção "Retomada" do `CLAUDE.md`                                                                                                                                                  | todas         | este arquivo                |
| 17  | 2026-12-11 | 5    | Benchmark de 100 partidas: gol → SUSPENSO com p99 de 15 ms (n=360). O corpo é melhor que o da publicação (p90 2,87 contra 3,44 ms); a cauda são pausas do host (máximo de 50 ms igual nas duas). O checkpoint custava de 205 a 408 µs por segundo na thread crítica                                                                                                                                     | Checkpoint incremental em rodízio (1/6 da pausa; partição parada não grava). Se o p99 local continuar acima, a prova vai para a VM da Fase 12 (12.5)                                                             | 5, 12         | `docs/benchmarks/`          |
| 18  | 2026-12-11 | 5    | Partidas de testes que nunca terminaram ficavam para sempre no checkpoint e voltavam a cada reinício                                                                                                                                                                                                                                                                                                    | TTL de inatividade (`ENGINE_IDLE_MATCH_TTL_S`, 3 h); a regra de liquidação dessas partidas fica para a Fase 7 (7.5)                                                                                              | 5, 7          | `engine.rs`                 |
| 19  | 2026-12-11 | 5    | CI: `test_500_matches_at_50x_lose_no_messages` falhou só no limite de atraso do gerador (p99 72,6 ms > 50 ms), sem perda de mensagens (24.438 entregues). Mesmo código passou 30 min antes; o teste já falhou no `main` em 2026-12-10 (63,95 ms). Causa provável: CPU disputada no runner compartilhado, com o motor consumindo os mesmos eventos desde a Fase 4. No Mac, o p99 é de 15,9 ms (ADR 0004) | A trava de atraso saiu do teste (que segue exigindo zero perda, duplicação e reordenação) e foi para o `make bench-latency` e a VM do passo 12.5; aprovado pelo usuário                                          | 2, 5, 12      | ADR 0004 (atualização)      |
| 20  | 2026-12-11 | 5    | Pedido do usuário: o README do `main` mostrava a Fase 4 "em andamento" depois de aprovada. A aprovação era marcada em `system.yaml` só na branch da fase seguinte, depois do merge, e o `main` ficava uma fase atrasado                                                                                                                                                                                 | Aprovação marcada e `make docs` rodado na branch da fase aprovada, antes do merge (regra 5); o merge do PR #6 já corrige a Fase 4 no `main`                                                                      | todas         | regra 5                     |
| 21  | 2026-12-11 | 5    | O artefato do simulador (`simulator_url` em `system.yaml`) não aparece para o login desta sessão: `get_artifact` responde "not found"                                                                                                                                                                                                                                                                   | Decisão do usuário: nada de artefato novo; a republicação fica para a sessão com o login dono, pela seção "Pendências para outra sessão"                                                                         | 5, todas      | `docs/simulator/index.html` |
| 22  | 2026-12-11 | 6    | O teste de caos da Fase 5 falhava às vezes localmente: depois do SIGKILL, o motor recomeçava a partida do zero e perdia a trava do trader. Causa: havia checkpoints da mesma partição de eventos em mais de uma partição do tópico (chave antiga, de UUID, que a compactação não remove), e a restauração ficava com o último lido, numa ordem que varia                                                | A restauração escolhe o checkpoint de maior `next_offset` por partição (`keep_newest`, com teste); 10 de 10 no teste de caos com o tópico antigo. O teste espera o checkpoint com a trava em vez de dormir 2,5 s | 5, 6          | `kafka.rs`                  |
| 23  | 2026-12-11 | 6    | Ao desenhar a partida da API, viu-se que o sink do Valkey descartava atualizações com a fila cheia e perdia as que falhavam numa queda do Valkey, deixando odds velhas com `_sequence` nova                                                                                                                                                                                                             | Livro próprio na tarefa do Valkey, gravação por transação, regravação total depois de falha e `_valid = 0` em lacunas; chave `odds:book:` com probabilidade justa e estado                                       | 6, 9          | ADR 0011, `valkey_book.rs`  |

## Decisões da fase atual ainda não aprovadas

- WebSocket em JSON por padrão e em Protobuf binário para quem pedir pelo subprotocolo; o k6 mede os dois (decisão do usuário em 2026-12-11, ADR 0011).
- Demais decisões da API propostas no ADR 0011: livro em memória por instância, sequência por partida numerada pela API, fan-out por perfil de cliente, JWT EdDSA, rate limit local no Envoy.

As decisões da Fase 5 foram aprovadas e estão no ADR 0010.

## Pendências para outra sessão

### Republicar o simulador interativo (ocorrência 21)

O usuário vai passar este item para a sessão logada na conta dona do artefato `https://claude.ai/artifact/Mtezz64sno4o2gdVt3sM7L` (`simulator_url` em `docs/architecture/system.yaml`). Nesta sessão, o artefato não aparece.

- **O que publicar:** o arquivo `docs/simulator/index.html` do `main` (commit `882f989` ou mais novo), gerado por `make docs`. Não edite à mão. Publique o arquivo inteiro como nova versão do mesmo artefato, mantendo o link.
- **O que a nova versão deve mostrar** (a versão publicada, `1796999357-81a2`, é de antes da aprovação da Fase 5):
  - fases 0 a 5 aprovadas e Fase 6 em andamento ("Fases aprovadas: 0 a 5 · em construção: Fase 6");
  - componente "Ao vivo e suspensão" como pronto;
  - "API de distribuição" e "Sportsbooks" como em construção.
- **Como conferir:** abrir o artefato e ver a Fase 5 marcada como concluída e a Fase 6 como atual.
- **Depois:** registrar aqui a versão publicada e apagar este item.

## Armadilhas conhecidas do ambiente

- Docker Desktop com 8 GB: suba só os perfis necessários. A latência local passa de 2 ms por causa do broker (ocorrência 11); não "otimize" o motor por isso.
- O README tem trechos gerados entre marcadores: edite `docs/architecture/*.yaml` e rode `make docs`, nunca o README direto.
- Mudou um `.proto`? Rode `make proto`, `make proto-lint` e `make proto-breaking`.
- Para medir latência, publique de dentro do compose (ocorrência 15).
- Commits usam o e-mail noreply do GitHub, já configurado no git local. Não troque (ocorrência 13).

## Regras para manter este arquivo

1. **A cada passo concluído**, atualize a linha do passo (situação, onde, comando que provou), no mesmo commit do código.
2. **Antes de encerrar uma sessão** ou perto do limite de uso, mesmo no meio de um passo, atualize "Onde estamos" com o que está pela metade e o próximo passo exato. Faça commit na branch da fase (`wip: ...` se os testes ainda não passam) e dê push.
3. **Toda ocorrência que mude o plano** (bug que muda o desenho, ferramenta que deixou de existir, meta que não fecha, pedido novo do usuário):
   - acrescente uma linha no registro de ocorrências;
   - ajuste os passos de **todas as fases afetadas**, inclusive as futuras, marcando os novos com ➕;
   - se mudar a arquitetura ou desviar do `HANDOFF.md`, abra um ADR; quando o usuário aprovar, registre no § 10 do `HANDOFF.md`.
4. **Nunca marque ✅ sem ter rodado o comando** e visto a saída. Se não deu para testar, escreva isso.
5. **Ao aprovar uma fase**, ainda **na branch da fase e antes do merge**: em `docs/architecture/system.yaml`, `approved_through` recebe o número da fase e `current_phase` o da fase seguinte; rode `make docs`, registre o resultado em `docs/PROGRESSO.md`, detalhe os passos da fase seguinte e faça commit. Só depois disso, faça o merge. Assim o README do `main` já mostra a fase como aprovada (ocorrência 20).
