# distribution-api

**O que é:** a API que entrega as odds aos sportsbooks (ADR 0011). Ela mantém em memória o livro de todas as partidas ao vivo, igual ao do motor, e a lista de partidas com times, placar e relógio. Cada cliente recebe as odds com a própria margem, o próprio método e o próprio catálogo, depois de se autenticar por OAuth2 client credentials. O WebSocket e o Envoy vêm nos próximos passos da Fase 6.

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

Com um cliente cadastrado no Postgres (`clients`, `client_catalog` e o hash Argon2id do segredo em `client_credentials`):

```bash
curl -s -X POST localhost:9200/oauth/token -d grant_type=client_credentials \
     -d client_id=<id> -d client_secret=<segredo>            # {"access_token": ..., "expires_in": 900}
curl -s -H "Authorization: Bearer <token>" "localhost:9200/markets?match_id=<partida>"
curl -s -H "Authorization: Bearer <token>" localhost:9200/clients/<id>/config
curl -s localhost:9200/.well-known/jwks.json                 # chave pública (Ed25519) para o Envoy
```

- **`/markets`:** devolve o mesmo JSON do snapshot do WebSocket (`ClientMatchSnapshot` no mapeamento canônico do Protobuf: campos em camelCase, enums pelo nome, `sequence` como texto). Uma partida sem nenhum comando de estado aparece como ABERTA.
- **Margem:** vale sobre as seleções oferecidas, renormalizadas para somar 1, com as mesmas funções do motor (`src/margin.rs`).

O contrato REST público fica em `docs/api/openapi.json`, gerado do código (utoipa). Um teste Rust confere que ele está em dia, e um teste Python confere que é OpenAPI válido. Os testes de integração validam as respostas contra ele.

## WebSocket (`GET /ws`)

```text
Authorization: Bearer <token>             # conferido no handshake (401 sem token válido)
Sec-WebSocket-Protocol: oddsim.v1.json    # padrão: JSON canônico do Protobuf (quadros de texto)
Sec-WebSocket-Protocol: oddsim.v1.proto   # Protobuf binário
```

- **Cliente envia** (`ClientMessage`): `{"subscribe": {"matchIds": [...]}}`, com lista vazia para todas as partidas ao vivo, ou `{"snapshotRequest": {"matchId": "..."}}`.
- **Servidor responde** (`ServerMessage`): um `snapshot` por partida e, depois, `delta` (odds que mudaram) e `stateChange` (SUSPENSO, ABERTO, FECHADO…). Todos levam `sequence`, um contador por partida sem buracos. Quem vê um salto pede `snapshotRequest`. Há `heartbeat` a cada 5 s.
- **Ordem:** suspensão → snapshot repreçado → reabertura, porque os estados do motor chegam no próprio fluxo de preços.
- **Encerramentos:** token vencido gera `ERROR_CODE_TOKEN_EXPIRED` e fecha com 4001. Cliente lento (fila do perfil cheia) gera `ERROR_CODE_SLOW_CONSUMER` e fecha com 4002. Nos dois casos, o cliente reconecta e assina de novo.
- **Fan-out por perfil:** clientes com a mesma margem, o mesmo método e o mesmo catálogo compartilham as mesmas mensagens, calculadas e serializadas uma vez por formato.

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
| `API_POSTGRES_URL` | postgres://odds@localhost:5432/odds | clientes, catálogos e credenciais |
| `API_JWT_PRIVATE_KEY` | vazio | chave Ed25519 (PKCS#8 PEM) que assina os tokens; vazio: chave temporária a cada início |
| `API_TOKEN_TTL_S` | 900 | validade do token |
| `API_CLIENT_CACHE_TTL_MS` | 30000 | quanto tempo uma mudança no cadastro do cliente leva para valer |
| `API_MIN_ODDS` | 1.01 | odd mínima para qualquer cliente |
| `API_WS_QUEUE` | 4096 | mensagens na fila de cada perfil; a conexão que fica tão atrás é fechada como lenta |
| `API_HEARTBEAT_MS` | 5000 | intervalo do heartbeat |
| `API_EVENT_BUFFER` | 65536 | eventos do livro em espera para os perfis |
| `API_HTTP_ADDR` | 0.0.0.0:9200 | HTTP |

## Como testar

```bash
./scripts/cargo.sh test -p odds-book -p distribution-api   # regras da partida (propriedade) e configuração
uv run pytest -m integration tests/infra/test_distribution_api.py tests/infra/test_distribution_auth.py tests/infra/test_distribution_ws.py  # livro, partidas, token, margem por cliente e WebSocket
```

## O que observar

- Em `/stats`, `book.gaps` deve ficar em 0; `feed.bad_books` também.
- `/internal/books/<id>` deve ser igual ao `HGETALL odds:book:<id>` no Valkey.
