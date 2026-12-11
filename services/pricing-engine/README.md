# pricing-engine

**O que é:** o motor de preço, em Rust. Ele consome os eventos das partidas, recalcula todos os mercados a cada evento e publica, numerado, só o que mudou.

**Por que existe:** está no caminho crítico de latência (gerador → Redpanda → motor → API). Não tem coletor de lixo e o cálculo é determinístico.

## Como rodar

```bash
make up && make history && make train      # infraestrutura e parâmetros do modelo
make engine-up                             # constrói e sobe o motor (perfil engine)
make sim MATCHES=10 SPEED=50               # eventos (ou: docker compose --profile sim run --rm feed-simulator ...)
curl localhost:9100/stats                  # contadores e latências p50/p99 por estágio
make bench-latency MATCHES=100 SPEED=10    # benchmark dentro da rede do Compose
make bench                                 # criterion do cálculo isolado
```

Grafana: http://localhost:3000, painel **"odds-sim: motor de preço"**. Os traces ficam no Tempo, com o serviço `pricing-engine` e um span por etapa.

## Configuração (`ENGINE_*`)

| Variável | Padrão | O que faz |
|---|---|---|
| `ENGINE_MARGIN` / `ENGINE_MARGIN_METHOD` | 0.06 / PROPORTIONAL | margem e método (regra 3) |
| `ENGINE_MIN_ODDS_CHANGE` | 0.001 | variação mínima para reenviar uma odd |
| `ENGINE_TRACE_EVERY` | 50 | 1 trace a cada N atualizações publicadas |
| `ENGINE_SINK_QUEUE` | 200000 | fila para Valkey e ClickHouse (cheia: descarta e conta) |
| `ENGINE_SOCKET_NAGLE_DISABLE` | true | manda mensagens pequenas na hora |
| `ENGINE_FETCH_WAIT_MAX_MS` | 10 | espera máxima de uma busca sem dados |

A lista completa está em `src/config.rs`.

## Arquitetura

```
crates/pricing-core   matemática pura (porte da referência Python, paridade de 1e-6)
crates/odds-proto     contratos gerados de proto/
src/book.rs           estado de uma partida, eventos aplicados, deltas
src/engine.rs         eventos/comandos/parâmetros → PriceUpdate numerado (puro, testado sem Kafka)
src/kafka.rs          thread do caminho crítico: consumir → precificar → publicar
src/sinks.rs          Valkey e ClickHouse em lote, fora do caminho crítico
src/telemetry.rs      HDR (exato) + OTLP (métricas e traces)
src/http.rs           /health, /stats, /stats/reset
```

## Como testar

```bash
make test         # Rust: unidade, proptest (numeração, suspensão); paridade com Python
make test-infra   # partida pelo Redpanda; nada publicado com a partida suspensa
```

## O que observar

- `/stats`:
  - `event_to_publish_ms` é a latência de ponta a ponta até o broker confirmar;
  - `event_transit_ms`, `engine_internal_ms` e `publish_ack_ms` mostram onde está o tempo;
  - `sinks.dropped` deve ficar em 0.
- No Valkey, `odds:price:<match_id>` guarda a odd atual de cada seleção e `_sequence`.
- No ClickHouse, `odds.odds_history` guarda uma linha por seleção publicada.
