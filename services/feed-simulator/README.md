# feed-simulator

**O que é:** o gerador de partidas de futebol falsas. Ele faz o papel do feed oficial de dados esportivos: simula partidas minuto a minuto e publica cada evento no Redpanda (tópico `match.events`, Protobuf `oddsim.v1.MatchEvent`).

**Por que existe:** o motor de preço (Fase 4) precisa de eventos chegando em tempo real, e o projeto não usa feeds licenciados.

## Como rodar

```bash
make up                                  # infraestrutura
make sim MATCHES=100 SPEED=10 SEED=42    # 100 partidas simultâneas a 10x
uv run odds-sim --dry-run --matches 5 --speed 0 --json   # sem Kafka, só o resumo
uv run odds-sim-calibrate --matches 10000                # tabela esperado x simulado
```

| Opção       | Variável          | Padrão               | Significado                                                          |
| ----------- | ----------------- | -------------------- | -------------------------------------------------------------------- |
| `--matches` | `SIM_MATCHES`     | 10                   | partidas simultâneas                                                 |
| `--speed`   | `SIM_SPEED`       | 10                   | 1 a 100 vezes o tempo real; `0` = o mais rápido possível (benchmark) |
| `--seed`    | `SIM_SEED`        | 42                   | mesma seed, mesmas partidas                                          |
| `--minutes` | `SIM_MINUTES`     | 90                   | duração da partida em minutos simulados                              |
| `--league`  | `SIM_LEAGUE_PATH` | `src/feed_simulator/league.yaml` | times, jogadores e parâmetros                                        |
| `--run-id`  | `SIM_RUN_ID`      | aleatório            | entra no `match_id`, para execuções repetidas não colidirem          |

A precedência é: padrão < YAML < variável de ambiente < flag (ADR 0002).

## O modelo

- **Gols:** taxa esperada por 90 minutos, igual a `base × vantagem de casa × ataque × defesa do adversário` (forma multiplicativa, como no Dixon-Coles da Fase 3). Cada minuto sorteia gol de jogada e pênalti. O pênalti é cobrado 75 s depois e convertido com 78% de probabilidade.
- **Pressão:** um time entra em pressão por 5 minutos (taxa e multiplicador configuráveis), o que aumenta gols, pênaltis e escanteios.
- **Cartões:** amarelos e vermelhos. O vermelho tira o jogador de campo, reduz a taxa de gols do time e aumenta a do adversário.
- **VAR:** parte dos gols é revisada, e a revisão pode anular o gol. O placar do `VAR_REVIEW_ENDED` já vem corrigido.
- **Substituições:** até 5 por time, entre os minutos 46 e 88. Elencos, escalações e substituições saem nos eventos, o que permite liquidar a prop "jogador marca" (Fase 7).
- **Calibração exata:** pressão e vermelhos mudam a taxa durante a partida, mas a intensidade de cada minuto é dividida pela esperança exata desses efeitos (`domain/intensity.py`). Assim, **a média de gols é exatamente a taxa configurada**, e o efeito continua valendo em cada partida.
- **Determinismo:** a aleatoriedade usa só `random.random()`, a única função com reprodutibilidade garantida entre versões do Python. Cada partida tem a seed `"<seed>:<índice>"`.

## Arquitetura

```
domain/    simulador puro (modelos, intensidades, RNG, eventos) — sem I/O nem relógio
ports.py   EventPublisher e Clock (interfaces)
adapters/  Kafka (confluent-kafka, idempotente, chave = match_id), memória, relógios
app/       configuração, orquestração assíncrona no ritmo pedido, CLI e calibração
```

## Como testar

```bash
make test        # invariantes (hypothesis), configuração, ritmo, mapeamento Protobuf
make test-slow   # testes estatísticos: 10.000 partidas por verificação, IC de 99%
make test-infra  # 500 partidas a 50x pelo Redpanda, sem perder mensagem
```

## O que observar

- O resumo do `odds-sim` mostra `delivered`, `failed` e `pending`. O processo termina com erro se algo não foi entregue.
- `schedule_lag_ms` é o atraso entre o horário previsto e a publicação real de cada evento (p50, p99 e máximo).
- No Redpanda Console (http://localhost:8080), o tópico `match.events` aparece decodificado em Protobuf.
