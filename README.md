# odds-sim

Simulador de uma plataforma B2B de odds esportivas, **com dados falsos**. Serve para estudar como as peças de uma plataforma dessas conversam entre si, medir desempenho de verdade (latência p50/p99, throughput, CPU, memória) e funcionar como portfólio e laboratório.

O plano completo, com fases, arquitetura e regras de negócio, está em [`HANDOFF.md`](HANDOFF.md). O andamento fica em [`docs/PROGRESSO.md`](docs/PROGRESSO.md) e as decisões em [`docs/adr/`](docs/adr/).

<!-- living-docs:start -->

<!-- Gerado por `make docs` a partir de docs/architecture. Não edite à mão. -->

## Como as peças conversam

![Arquitetura animada: mensagens percorrendo os componentes](docs/architecture/flow.svg)

Cada bolinha é uma mensagem. Os cenários se alternam: um lance comum, um gol que suspende os mercados, uma aposta ao vivo e o treino dos modelos. O que já existe aparece sólido, a fase em construção pulsa em vermelho, e o que ainda está planejado aparece tracejado, com as mensagens vazadas.

**Simulador interativo:** [abrir](https://claude.ai/artifact/Mtezz64sno4o2gdVt3sM7L). Dá para forçar gol, cartão vermelho e carga 10 vezes maior, e clicar em cada bloco para ver o que ele faz. A página também está em `docs/simulator/index.html`.

### Progresso por fase

| Fase | Nome | Situação |
|---:|---|---|
| 0 | Ambiente e esqueleto | ✅ aprovada |
| 1 | Contratos e infraestrutura local | ✅ aprovada |
| 2 | Gerador de partidas falsas | ✅ aprovada |
| 3 | Modelos quantitativos | ✅ aprovada |
| 4 | Motor de preço em Rust | ✅ aprovada |
| 5 | Ao vivo e suspensão | ✅ aprovada |
| 6 | API de distribuição | 🛠️ em andamento |
| 7 | Apostas, risco e liquidação | ⏳ planejada |
| 8 | BetBuilder | ⏳ planejada |
| 9 | Console de trading e widget | ⏳ planejada |
| 10 | CoPilot de IA | ⏳ planejada |
| 11 | Observabilidade e carga | ⏳ planejada |
| 12 | Deploy na nuvem | ⏳ planejada |
| 13 | Gateways de borda (condicional) | ⏳ planejada |

### Componentes

| Componente | Tecnologia | O que faz | Fase | Situação |
|---|---|---|---:|---|
| [Redpanda](docker-compose.yml) | API Kafka · 8 tópicos | Barramento de eventos. Tópicos particionados por match_id garantem a ordem dentro de cada partida. | 1 | ✅ pronto |
| [Gerador de partidas](services/feed-simulator) | Python 3.12 · asyncio | Faz o papel do feed oficial. Simula partidas minuto a minuto (Poisson calibrado) e publica cada lance como Protobuf. | 2 | ✅ pronto |
| [Data lake](infra) | RustFS (S3) · Parquet | Guarda o histórico bruto de partidas e eventos para treinar os modelos. | 3 | ✅ pronto |
| [Modelos](quant) | Dixon-Coles · LightGBM · MLflow · Dagster | Treinam fora do caminho crítico, comparam campeão e desafiante e publicam só os parâmetros para o motor. | 3 | ✅ pronto |
| [ClickHouse](infra/clickhouse) | histórico de odds | Banco colunar com toda odd publicada e a odd de fechamento de cada seleção (base do CLV). | 4 | ✅ pronto |
| [Grafana](infra/otel) | OpenTelemetry · otel-lgtm | Recebe traces e métricas de cada serviço e mostra a latência p50 e p99 de cada etapa. | 4 | ✅ pronto |
| [Motor de preço](services/pricing-engine) | Rust · tokio · rdkafka | Recalcula probabilidades e odds a cada evento, aplica a margem e publica só o que mudou, com sequência por partida. Meta p99 < 2 ms. | 4 | ✅ pronto |
| [Valkey](docker-compose.yml) | protocolo Redis | Preço atual em memória, para a API e o console lerem em microssegundos. | 4 | ✅ pronto |
| [Ao vivo e suspensão](crates/live-control) | Rust · crate no motor | Máquina de estados dos mercados. Gol, pênalti, vermelho e VAR suspendem a partida antes de qualquer cálculo; pênalti, VAR e trader seguram a reabertura até acabarem. O estado é salvo a cada segundo e volta do Redpanda se o motor cair. | 5 | ✅ pronto |
| [API de distribuição](services/distribution-api) | Rust axum · Envoy | Mantém em memória o livro de todas as partidas, lido do Redpanda e iniciado sem lacunas a partir do Valkey; entrega snapshot e deltas numerados por WebSocket, com margem, limites e catálogo de cada sportsbook. O Envoy na frente confere o token e limita a taxa de cada cliente. | 6 | 🛠️ em construção |
| [Sportsbooks](tests/load) | clientes k6 | Clientes falsos que recebem as odds e mandam apostas, em milhares de conexões simultâneas. | 6 | 🛠️ em construção |
| [Risco e liquidação](services/risk-settlement) | exposição · CLV · ledger | Aceita ou recusa apostas, controla a exposição por seleção e liquida no fim do jogo. | 7 | ⏳ planejado |
| [PostgreSQL](migrations/postgres) | clientes · apostas · ledger | Cadastro e ledger imutável de partidas dobradas, que sempre soma zero. | 7 | 🧱 infra pronta |
| [BetBuilder](services/betbuilder) | Rust · rayon · Monte Carlo | Simula o resto da partida milhares de vezes para precificar combinadas do mesmo jogo, levando em conta a correlação. | 8 | ⏳ planejado |
| [Console de trading](web/trading-console) | React · AG Grid · ECharts | Grade em tempo real para traders, com suspensão e ajuste manual de preço. | 9 | ⏳ planejado |
| [Widget](web/widget) | Web Component (Lit) | Estatísticas e BetBuilder que os sportsbooks embutem com uma tag. | 9 | ⏳ planejado |
| [CoPilot de IA](services/copilot) | API do Claude · tool calling | Transforma texto em combinação válida. Toda odd mostrada vem da API, nunca do modelo de linguagem. | 10 | ⏳ planejado |

### Mensagens entre componentes

| De → para | Mensagem | Por onde | Tipo | Situação |
|---|---|---|---|---|
| Gerador de partidas → Redpanda | MatchEvent | tópico match.events | evento | ✅ pronto |
| Redpanda → Motor de preço | MatchEvent | tópico match.events | evento | ✅ pronto |
| Motor de preço → Ao vivo e suspensão | evento de perigo | chamada no mesmo processo | evento | ✅ pronto |
| Ao vivo e suspensão → Redpanda | MarketStatus | tópico markets.control | controle, dados e telemetria | ✅ pronto |
| Motor de preço → Redpanda | EngineCheckpoint | tópico engine.checkpoints (compactado) | controle, dados e telemetria | ✅ pronto |
| Redpanda → Data lake | histórico | Parquet no S3 | controle, dados e telemetria | ✅ pronto |
| Data lake → Modelos | treino | Dagster | controle, dados e telemetria | ✅ pronto |
| Modelos → Motor de preço | parâmetros | JSON versionado · Valkey + tópico | controle, dados e telemetria | ✅ pronto |
| Motor de preço → Valkey | livro atual | odds:book (fora do caminho crítico) | odd | ✅ pronto |
| Valkey → API de distribuição | livro na partida | carga + reconciliação | controle, dados e telemetria | 🛠️ em construção |
| Redpanda → API de distribuição | MatchEvent | tópico match.events (partidas) | evento | 🛠️ em construção |
| Motor de preço → API de distribuição | PriceUpdate (deltas e estados) | tópico prices.updates | odd | 🛠️ em construção |
| Motor de preço → ClickHouse | histórico em lote | inserção assíncrona | odd | ✅ pronto |
| API de distribuição → Sportsbooks | snapshot + deltas | WebSocket | odd | 🛠️ em construção |
| Sportsbooks → API de distribuição | aposta | REST | aposta | 🛠️ em construção |
| API de distribuição → Risco e liquidação | Bet | tópico bets.placed | aposta | ⏳ planejado |
| Risco e liquidação → API de distribuição | BetDecision | tópico bets.decisions | controle, dados e telemetria | ⏳ planejado |
| Risco e liquidação → PostgreSQL | ledger | SQL | controle, dados e telemetria | ⏳ planejado |
| BetBuilder → API de distribuição | combinada | HTTP interno | odd | ⏳ planejado |
| CoPilot de IA → BetBuilder | combinação | tool calling | aposta | ⏳ planejado |
| Console de trading → API de distribuição | suspender · ajustar | WebSocket | controle, dados e telemetria | ⏳ planejado |
| Widget → API de distribuição | estatísticas | WebSocket | odd | ⏳ planejado |
| Motor de preço → Grafana | traces e métricas | OTLP | controle, dados e telemetria | ✅ pronto |
| API de distribuição → Grafana | traces e métricas | OTLP | controle, dados e telemetria | 🛠️ em construção |

### Cenários passo a passo

**Um lance comum vira odd nova**

1. **Gerador de partidas → Redpanda:** O gerador publica o lance com o header x-created-at-ns.
2. **Redpanda → Motor de preço:** O motor consome o evento da partida, na ordem.
3. **Motor de preço → Valkey:** O livro atual vai para o Valkey, fora do caminho crítico.
4. **Motor de preço → API de distribuição:** Só as odds que mudaram saem, com sequência crescente. _(em construção, Fase 6)_
5. **API de distribuição → Sportsbooks:** Cada sportsbook recebe o delta com a sua margem. _(em construção, Fase 6)_

**Gol → suspensão → nova precificação → reabertura**

1. **Gerador de partidas → Redpanda:** O gerador publica o GOAL.
2. **Redpanda → Motor de preço:** O motor consome o gol e o entrega à máquina de estados.
3. **Motor de preço → Ao vivo e suspensão:** Evento de perigo: a partida vai para SUSPENSO.
4. **Ao vivo e suspensão → Redpanda:** SUSPENSO sai em markets.control antes de qualquer cálculo (~0,1 ms dentro do motor).
5. **Motor de preço → API de distribuição:** O motor reprecifica e publica um snapshot; só depois sai ABERTO. _(em construção, Fase 6)_
6. **API de distribuição → Sportsbooks:** Os sportsbooks recebem o snapshot reaberto. _(em construção, Fase 6)_

**Uma aposta ao vivo**

1. **Sportsbooks → API de distribuição:** O sportsbook manda a aposta com a odd que viu. _(em construção, Fase 6)_
2. **API de distribuição → Risco e liquidação:** Depois do atraso ao vivo, o risco confere mercado, odd e limite. _(planejado, Fase 7)_
3. **Risco e liquidação → PostgreSQL:** Aceita, a aposta entra no ledger. _(planejado, Fase 7)_
4. **Risco e liquidação → API de distribuição:** A decisão volta ao sportsbook. _(planejado, Fase 7)_

**Treino e publicação de parâmetros**

1. **Redpanda → Data lake:** O histórico de partidas vira Parquet no data lake.
2. **Data lake → Modelos:** Dixon-Coles e LightGBM treinam e são comparados no MLflow.
3. **Modelos → Motor de preço:** O campeão publica os parâmetros versionados.

### Números medidos

Só entram valores medidos, cada um com a data e o comando que o reproduz.

| Medida | Valor | Fase | Medido em | Como reproduzir |
|---|---:|---:|---|---|
| Memória da stack inteira em repouso. Teto somado dos limites, cerca de 5,3 GB. | 1.663 MiB | 1 | 09/12/2026 | `docker stats --no-stream` |
| make up até todos os serviços healthy (imagens em cache). Na CI, baixando as imagens, 70 a 101 s. | 14 s | 1 | 09/12/2026 | `make down && make up` |
| Mensagens conferidas após 500 partidas a 50x. Sem perda, duplicação ou inversão de sequência por partida. | 24.438 de 24.438 | 2 | 10/12/2026 | `make test-infra` |
| Atraso p99 sobre o horário previsto, 500 partidas a 50x. Máximo 19,7 ms; 24.438 eventos entregues, 0 perdidos. | 15,9 ms | 2 | 10/12/2026 | `uv run odds-sim --matches 500 --speed 50 --seed 2026 --json` |
| Eventos publicados e confirmados por segundo (sem limite de velocidade). 244.070 eventos, 0 falhas. Com lz4 e linger.ms=5, 78.881 eventos/s. | 75.469 eventos/s | 2 | 10/12/2026 | `SIM_KAFKA_LINGER_MS=1 uv run odds-sim --matches 5000 --speed 0 --seed 7 --json` |
| RPS do 1X2 do campeão (Dixon-Coles) em 6 temporadas de teste. LightGBM 0,21555; o desafiante perde com IC de 95% entre +0,00008 e +0,00188. | 0,21458 (oráculo 0,21419) | 3 | 10/12/2026 | `make history && make train` |
| Maior erro entre as 40 forças estimadas pelo Dixon-Coles (60 temporadas). Erro médio 1,5%; base 1,0% e mando de campo 1,4% do valor verdadeiro. | 3,5 % | 3 | 10/12/2026 | `uv run odds-recovery --seasons 60 --seed 2024` |
| Memória do servidor MLflow em uso. Limite de 512 MiB; com o executor de jobs ligado passava de 1 GB. | 398 MiB | 3 | 10/12/2026 | `docker stats --no-stream` |
| make train de ponta a ponta (lago → MLflow → Kafka e Valkey). 1,9 s dentro do pipeline; 11.376 partidas de treino e teste. | 5,1 s | 3 | 10/12/2026 | `time make train` |
| Um salto produtor → Redpanda → consumidor, p99, sem carga (3 rodadas). p50 0,27 a 0,30 ms; máximo até 55 ms com o host sob pressão de memória. | 3,36 ms (pior rodada; melhor 1,15) | 4 | 11/12/2026 | `docker compose --profile sim run --rm --entrypoint python feed-simulator /bench/broker_baseline.py` |
| Evento criado → odd confirmada pelo broker, p99 (100 partidas a 10x, dentro do Compose). p50 1,54 ms; meta p99 < 2 ms não atingida neste Mac (5,8 GB de swap; um salto pelo broker já tem p99 de 1,1 a 3,4 ms). | 5,82 ms | 4 | 11/12/2026 | `make bench-latency MATCHES=100 SPEED=10 SEED=42` |
| Dentro do motor (consumido → publicação enfileirada), p99. p50 0,07 ms; 4.402 atualizações, 108.707 cotações, 0 descartes. | 0,3 ms | 4 | 11/12/2026 | `make bench-latency MATCHES=100 SPEED=10 SEED=42` |
| Maior diferença Rust × Python em 10.000 estados (330.000 seleções). Probabilidades sempre; odds das seleções publicadas. | 7,6e-11 (tolerância 1e-6) | 4 | 10/12/2026 | `make test-parity` |
| Cálculo isolado dos 16 mercados de uma partida ao vivo (criterion). Meta 200 µs; power 6,0 µs e Shin 5,7 µs. | 3,23 µs | 4 | 10/12/2026 | `make bench` |
| Checkpoint das 100 partidas na thread crítica (6 partições de uma vez), p99. p50 205 µs; cerca de 14 KB por partição. Em rodízio, a pausa cai para cerca de 1/6. | 408 µs (agora 1 partição por vez, só se mudou) | 5 | 11/12/2026 | `teste temporário em release (ocorrência 17 em docs/ESTADO-ATUAL.md)` |
| Gol forçado no make e2e → SUSPENSO, partida completa dentro do compose. Snapshot repreçado e ABERTO em 1,58 ms; 5 gols, 5 suspensões e reaberturas, fim FECHADO; p99 das 5 suspensões 2,17 ms. | 1,41 ms | 5 | 11/12/2026 | `make e2e` |
| Gol criado no gerador → SUSPENSO confirmado pelo broker, p99, 100 partidas a 10x. p50 1,53 ms e p90 2,77 ms. Dentro do motor, o span suspend leva menos de 0,1 ms; o resto são os saltos pelo broker com o Mac em swap. A prova vai para a VM da Fase 12. | 5,42 ms (meta 5; n=360) | 5 | 11/12/2026 | `make bench-latency MATCHES=100 SPEED=10 SEED=42` |
| WebSockets simultâneos pelo gateway sem erros nem buracos de sequência, JSON e binário. Cerca de 2,1 milhões de quadros em 80 s, ~27 eventos/s; API com 85 MiB. | 1.000 sockets (0 erros, 0 buracos) | 6 | 12/12/2026 | `make load SCENARIO=ws-1000 HOLD_S=60` |
| Evento no gerador → quadro lido pelo cliente, p99, 100 sockets pelo gateway. p50 2,8 ms; a parte só da API tem p99 de 3,1 ms. Com 1.000 sockets o p99 vai a 274 ms porque o k6 ocupa 5 das 8 CPUs e cada escrita custa ~150 µs no Docker Desktop; a meta de 10 ms vai para a VM da Fase 12 (desvio proposto). | 16,4 ms (meta 10) | 6 | 12/12/2026 | `STEPS=100 HOLD_S=60 ./scripts/load/run.sh` |

<!-- living-docs:end -->

## Primeiros passos

```bash
make doctor   # confere ferramentas, versões e a máquina
make setup    # instala dependências (uv, pnpm, cargo) e os hooks do pre-commit
make test     # testes rápidos das três linguagens
make help     # lista todos os comandos
```

## Estrutura

| Pasta       | O que tem                                                       |
| ----------- | --------------------------------------------------------------- |
| `proto/`    | contratos Protobuf (Fase 1)                                     |
| `services/` | serviços: gerador (Python), motor, API, BetBuilder (Rust), etc. |
| `quant/`    | modelos quantitativos e pipelines (Fase 3)                      |
| `web/`      | console de trading (React) e widget (Lit)                       |
| `infra/`    | Terraform, k3s e observabilidade                                |
| `tests/`    | ponta a ponta e carga (k6)                                      |
| `docs/`     | ADRs, progresso e regras de negócio                             |

## Fora do escopo

Dinheiro real, dados esportivos licenciados e dados pessoais de apostadores reais.
