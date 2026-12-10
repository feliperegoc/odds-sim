# proto

**O que é:** os contratos de mensagens entre os serviços, em Protobuf (pacote `oddsim.v1`).

**Por que existe:** os serviços só se comunicam por mensagens tipadas e versionadas. O `buf` verifica o estilo (`buf lint`) e impede mudanças que quebrem quem consome as mensagens (`buf breaking`).

| Mensagem                       | Tópico               | Chave      |
| ------------------------------ | -------------------- | ---------- |
| `MatchEvent`                   | `match.events`       | `match_id` |
| `PriceUpdate` (com `sequence`) | `prices.updates`     | `match_id` |
| `MarketStatus`                 | `markets.control`    | `match_id` |
| `Bet`                          | `bets.placed`        | `match_id` |
| `BetDecision`                  | `bets.decisions`     | `match_id` |
| `Settlement`                   | (liquidação, Fase 7) | –          |

**Como usar:**

```bash
make proto           # gera o código (Python em libs/python/odds-proto)
make proto-lint      # buf lint + formatação
make proto-breaking  # compara com a branch main
```

**O que observar:**

- Todo enum começa em `*_UNSPECIFIED = 0`.
- Dinheiro sempre em `int64 *_minor`.
- O produtor grava o header Kafka `x-created-at-ns`, que é usado para medir a latência.
