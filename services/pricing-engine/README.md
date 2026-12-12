# pricing-engine

**O que é:** o motor de preço, em Rust. Ele consome os eventos das partidas, suspende os mercados em eventos de perigo, recalcula todos os mercados a cada evento e publica, numerado, só o que mudou. Reabre a partida com um snapshot depois de repreçar.

**Por que existe:** está no caminho crítico de latência (gerador → Redpanda → motor → API). Não tem coletor de lixo e o cálculo é determinístico.

## Como rodar

```bash
make up && make history && make train      # infraestrutura e parâmetros do modelo
make engine-up                             # constrói e sobe o motor (perfil engine)
make sim MATCHES=10 SPEED=50               # eventos (ou: docker compose --profile sim run --rm feed-simulator ...)
curl localhost:9100/stats                  # contadores e latências p50/p99 por estágio
make bench-latency MATCHES=100 SPEED=10    # benchmark dentro da rede do Compose
make bench                                 # criterion do cálculo isolado
make e2e                                   # partida completa com gol forçado: suspende → repreça → reabre
```

Grafana: http://localhost:3000, painel **"odds-sim: motor de preço"**. Os traces ficam no Tempo, com o serviço `pricing-engine` e um span por etapa. Todo gol gera um trace com `suspend` e `market.suspended` (a janela em que a partida ficou fechada).

## Configuração (`ENGINE_*`)

| Variável | Padrão | O que faz |
|---|---|---|
| `ENGINE_MARGIN` / `ENGINE_MARGIN_METHOD` | 0.06 / PROPORTIONAL | margem e método (regra 3) |
| `ENGINE_MIN_ODDS_CHANGE` | 0.001 | variação mínima para reenviar uma odd |
| `ENGINE_TRACE_EVERY` | 50 | 1 trace a cada N atualizações publicadas |
| `ENGINE_SINK_QUEUE` | 200000 | fila para Valkey e ClickHouse (cheia: descarta e conta) |
| `ENGINE_SOCKET_NAGLE_DISABLE` | true | manda mensagens pequenas na hora |
| `ENGINE_FETCH_WAIT_MAX_MS` | 10 | espera máxima de uma busca sem dados |
| `ENGINE_CHECKPOINT_TOPIC` / `ENGINE_CHECKPOINT_INTERVAL_MS` | engine.checkpoints / 1000 | onde e a cada quanto o estado é salvo (uma partição por vez, só se mudou) |
| `ENGINE_IDLE_MATCH_TTL_S` | 10800 | partida sem nenhum evento por esse tempo sai da memória e do checkpoint |

A lista completa está em `src/config.rs`.

## Arquitetura

```
crates/pricing-core   matemática pura (porte da referência Python, paridade de 1e-6)
crates/odds-proto     contratos gerados de proto/
crates/live-control   máquina de estados dos mercados (regras 5 e 6), pura
src/book.rs           estado de uma partida, eventos aplicados, deltas
src/engine.rs         eventos/comandos/parâmetros → MarketStatus + PriceUpdate numerados (puro, testado sem Kafka)
src/kafka.rs          thread do caminho crítico: restaurar → consumir → suspender → precificar → publicar → reabrir
src/sinks.rs          Valkey e ClickHouse em lote, fora do caminho crítico
src/telemetry.rs      HDR (exato) + OTLP (métricas e traces)
src/http.rs           /health, /stats, /stats/reset
```

## Como testar

```bash
make test         # Rust: unidade, proptest (estados, travas, numeração); paridade com Python
make test-infra   # partida pelo Redpanda; gol → suspende → reabre; caos: motor morto e restaurado
make e2e          # partida completa com gol forçado e linha do tempo
```

## O que observar

- `/stats`:
  - `event_to_publish_ms` é a latência de ponta a ponta até o broker confirmar;
  - `event_transit_ms`, `engine_internal_ms` e `publish_ack_ms` mostram onde está o tempo;
  - `event_to_suspend_ms` é o tempo do gol (criação no gerador) até o SUSPENSO confirmado pelo broker; meta p99 < 5 ms;
  - `sinks.dropped` deve ficar em 0.
- Em `prices.updates`, cada transição do motor (SUSPENSO, ABERTO, FECHADO) também sai como uma atualização sem preços, com a sequência seguinte e o comando em `state_change`. Assim preço e estado de uma partida chegam a quem consome numa ordem só (ADR 0011, item 3b).
- Em `markets.control`, os comandos do motor têm `origin = "pricing-engine"` e `sequence` por partida. Comandos de outra origem (por exemplo, um trader) seguram a partida até um ABERTO manual (de origem diferente do motor).
- Ao reiniciar, o log mostra `restored from checkpoints` e `/stats` mostra `restored_matches`.
- No Valkey, `odds:book:<match_id>` guarda o livro atual (ADR 0011): por seleção, `probabilidade justa;odd;retirada (0|1)`, mais `_sequence`, `_valid` (0 depois de uma atualização perdida, até o próximo snapshot), `_state` e `_state_at_ns`. Cada partida é gravada numa transação.
- No ClickHouse, `odds.odds_history` guarda uma linha por seleção publicada.
