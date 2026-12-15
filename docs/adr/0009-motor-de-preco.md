# ADR 0009 – Motor de preço em Rust (Fase 4)

- **Status:** aceito em 2026-12-11, com desvio: a meta p99 < 2 ms de ponta a ponta será comprovada na VM Linux de benchmark da Fase 12 (decisão do usuário). Diretriz do usuário: priorizar desempenho em todas as decisões.
- **Data:** 2026-12-11

## Decisões

1. **Três crates no workspace:**
   - `pricing-core`: matemática pura, sem I/O;
   - `odds-proto`: os contratos de `proto/`, gerados com `prost`;
   - `pricing-engine`: o serviço.
     O `pricing-core` é um porte linha a linha da referência Python, incluindo o `brentq` do SciPy, para que as raízes das margens power e Shin coincidam com as da referência, e não só fiquem próximas.
2. **Paridade:** um binário (`pricing-parity`) recebe casos em JSONL. O pytest gera 10.000 estados com seed fixa e compara cada probabilidade, flag de publicação e push, e a odd de cada seleção publicada, com tolerância de 1e-6.
   - **Odds não publicadas ficam fora da comparação** (p < 0,4%): elas nunca saem do motor, e com q ≈ 0 o arredondamento separa 9e15 de infinito.
   - **A paridade achou um bug nas duas implementações:** a correção ρ era aplicada com minuto 0, mas já com gols ou cartões. Agora ela só vale num estado realmente pré-jogo.
3. **Uma thread no caminho crítico:** consumir, decodificar, precificar, calcular o delta e enfileirar a publicação.
   - **Partições atribuídas direto, sem grupo de consumo:** eventos e comandos a partir do fim; parâmetros a partir do começo do tópico compactado.
   - **Fora do caminho crítico:** Valkey e ClickHouse ficam atrás de uma fila limitada com `try_send`. Se a fila encher, a linha é descartada e contada, mas o motor nunca espera.
4. **Deltas:**
   - **Snapshot:** a primeira publicação de uma partida e cada reabertura são snapshots.
   - **Delta:** depois disso, só saem as seleções cuja odd mudou pelo menos `min_odds_change` (0,001), as que apareceram e as retiradas. Uma seleção retirada sai com `withdrawn = true`, campo novo e compatível no `SelectionPrice`.
   - **Numeração:** o `sequence` cresce de 1 em 1 por partida, sem buracos, garantido por proptest.
5. **Suspensão (regra 5):** com a partida suspensa via `markets.control`, o motor continua precificando, mas não publica nada. Ao reabrir, publica um snapshot com o estado mais recente. A máquina de estados completa vem na Fase 5.
6. **Contratos ampliados, sem quebra:**
   - `MatchEvent.home_team_id` e `away_team_id`: o motor precisa saber qual linha da tabela de 380 confrontos usar.
   - `ModelParameters.player_shares`: para a prop "jogador marca", com a participação estimada pelo `quant` no histórico.
   - `PriceUpdate.SelectionPrice.withdrawn`.
   - A mensagem `SimulatorHeartbeat`.
7. **Medição de latência:**
   - **Ponta a ponta** = header `x-created-at-ns` do gerador até a **confirmação do broker** da publicação do `PriceUpdate`, que é o ponto final mais honesto.
   - **Por estágio:** trânsito do evento, interno ao motor, confirmação da publicação e cálculo. Ficam em histogramas HDR exatos (`/stats`) e em métricas OTLP (painel "odds-sim: motor de preço" no Grafana).
   - **Traces:** uma a cada 50 atualizações publicadas gera um trace com um span por etapa.
8. **Três causas de latência encontradas e corrigidas:**
   - **Produtor idempotente do gerador:** espera cerca de 500 ms pelo ID do broker antes da primeira mensagem, depois de os eventos já terem sido carimbados. Agora o gerador publica um `SimulatorHeartbeat` e espera a confirmação antes de começar.
   - **Algoritmo de Nagle:** o padrão do librdkafka segura pacotes TCP pequenos, o que gerava picos de até cerca de 30 ms. Agora fica desligado no gerador e no motor (`socket.nagle.disable`).
   - **`league.yaml` fora do pacote:** a liga não era encontrada dentro da imagem. Agora vai dentro do pacote.
9. **Imagens:**
   - **Gerador:** construído para amd64 e arm64 na CI, com QEMU.
   - **Motor:** amd64 na CI e arm64 nativo no Mac (Apple Silicon). Compilar Rust sob QEMU leva tempo demais. Se aparecer um runner arm64 na CI, ele passa a cobrir os dois.

## Medição de aceitação (2026-12-11)

`make bench-latency MATCHES=100 SPEED=10 SEED=42`, dentro da rede do Compose, com 4.858 eventos, 4.402 atualizações e 108.707 cotações, sem nenhum descarte (`docs/benchmarks/latency-20261211T123238Z.json`):

| Trecho                         |     p50 |         p99 |    máx. |
| ------------------------------ | ------: | ----------: | ------: |
| Evento criado → odd confirmada | 1,54 ms | **5,82 ms** | 35,1 ms |
| Trânsito do evento até o motor | 0,91 ms |     3,78 ms | 21,1 ms |
| Dentro do motor                | 0,07 ms |     0,30 ms |  2,5 ms |
| Confirmação da publicação      | 0,47 ms |     2,96 ms | 25,9 ms |

O host estava com 5,8 GB de swap em uso. O motor responde por 0,30 ms do p99; o restante vem dos dois saltos pelo broker.

## Consequências

- **Teste de latência:** `make bench-latency` mede o caminho crítico inteiro dentro da rede do Compose (ADR 0001) e grava o resultado em `docs/benchmarks/`, com o estado de memória do host.
- **Limite local da meta:** neste Mac com Docker Desktop, um único salto pelo Redpanda já tem p99 entre 1,1 e 3,4 ms (`scripts/bench/broker_baseline.py`), e o broker registrou pausas de até 1,4 s sob pressão de memória. Por isso a meta de p99 < 2 ms de ponta a ponta, que inclui dois saltos, depende de uma máquina Linux dedicada (Fase 12) ou de um host sem pressão de memória. Ver o checkpoint da Fase 4.

## Atualização (2026-12-15, Fase 7)

O motor precifica a partir do momento em que as duas escalações são conhecidas, antes do `KICK_OFF`: o primeiro snapshot (sequência 1) sai na segunda escalação, com o 1X2, os totais, o handicap, ambas marcam e as duas props de jogador, no estado de minuto 0. O `KICK_OFF` não muda probabilidades e não gera delta. Comandos de trader e reaberturas também reprecificam nessa janela (`MatchBook::priceable`). Decisão do usuário no ADR 0012 (ocorrência 36).

Também desde a Fase 7, o processo sai com erro quando a thread de preços termina (por exemplo, se subiu antes do broker), e a política de reinício do contêiner tenta de novo; antes ele ficava saudável e parado (ocorrência 38).
