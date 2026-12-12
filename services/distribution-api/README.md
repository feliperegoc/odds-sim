# distribution-api

**O que é:** a API que entrega as odds aos sportsbooks (ADR 0011). Nesta etapa, ela mantém em memória o livro de todas as partidas ao vivo, igual ao do motor, e a lista de partidas com times, placar e relógio (`GET /fixtures`). `/markets`, `/clients/{id}/config`, o WebSocket, a margem por cliente e a autenticação vêm nos próximos passos da Fase 6.

**Por que existe:** o caminho do evento até o cliente não pode passar por banco ou cache a cada mensagem. Cada instância lê `prices.updates` e `markets.control` direto do Redpanda e guarda o livro em memória.

## Como rodar

```bash
make up && make history && make train         # infraestrutura e parâmetros do modelo
docker compose --profile engine --profile api up -d --build --wait pricing-engine distribution-api
curl localhost:9200/health                    # "ready": true depois de carregar o Valkey
curl localhost:9200/stats                     # mensagens, snapshots, deltas, lacunas, descartes
curl localhost:9200/internal/books/<match_id> # livro da partida no formato odds:book:
curl 'localhost:9200/fixtures?status=LIVE'   # partidas ao vivo: times, placar, relógio
make openapi                                  # regenera docs/api/openapi.json a partir do código
```

O contrato REST público fica em `docs/api/openapi.json`, gerado do código (utoipa). Um teste Rust confere que ele está em dia, e um teste Python confere que é OpenAPI válido. Os testes de integração validam as respostas contra ele.

## Partida sem lacuna

1. Começa a ler os dois tópicos `API_LOOKBACK_MS` antes do agora (padrão 10 s).
2. Carrega todos os `odds:book:` do Valkey e fica pronta.
3. Aplica as mensagens em ordem. O que o Valkey já tinha é descartado: um snapshot sempre vale, um delta só se for o próximo, o estado pelo horário.
4. Depois da janela, relê o Valkey uma vez e reconcilia (atualizações ou estados perdidos sem nenhuma mensagem depois).

As regras ficam em `crates/odds-book` (módulo `live`), sem I/O e cobertas por testes de propriedade.

## Configuração (`API_*`)

| Variável | Padrão | O que faz |
| --- | --- | --- |
| `API_BROKERS` | localhost:19092 | Redpanda |
| `API_VALKEY_URL` | redis://localhost:6379 | de onde o livro é carregado na partida |
| `API_LOOKBACK_MS` | 10000 | janela de releitura e momento da segunda leitura do Valkey |
| `API_FIXTURES_LOOKBACK_MS` | 10800000 | desde quando `match.events` é relido para montar as partidas; partida sem evento por esse tempo sai da lista |
| `API_HTTP_ADDR` | 0.0.0.0:9200 | HTTP |

## Como testar

```bash
./scripts/cargo.sh test -p odds-book -p distribution-api   # regras da partida (propriedade) e configuração
uv run pytest -m integration tests/infra/test_distribution_api.py  # livro igual ao do motor, inclusive depois de reiniciar a API
```

## O que observar

- Em `/stats`, `book.gaps` deve ficar em 0; `feed.bad_books` também.
- `/internal/books/<id>` deve ser igual ao `HGETALL odds:book:<id>` no Valkey.
